//! A backward closure over signed supports, shared by both planning scopes.
//! Keep *either* direction of a target term. A negative demand, negative
//! coefficient, or a binding equality on a co-product may require a consumer.
//! For ordinary rows with free surplus, only retained inputs need providers.
//! A retained exact co-product also needs its consuming columns. Only follow
//! that edge once its producing column is needed, so unrelated components
//! with internal balances do not become roots of the search.

use std::collections::VecDeque;

use metatorio_core::{Context, DualVar, LocatedDualVar, Location};
use metatorio_data::store::PrototypeStore;
use metatorio_solver::{AIndexMap, AIndexSet, ItemIdent, SolverData};

use super::pricing::{PricingGroup, pricing_group_io};
use super::{LocationPricing, TransportPricingPool};
use crate::solve::ExpandedVarId;
use crate::universe::UniverseVarId;

pub(super) fn prune_single_factory_backward_cone(
    problem: &mut SolverData<DualVar, ExpandedVarId>,
    groups: &mut Vec<PricingGroup>,
    ctx: &Context,
) -> Option<AIndexSet<DualVar>> {
    let supports = groups.iter().map(|group| pricing_group_io(group, ctx));
    let (rows, mut keep) = prune(problem, supports, |_, _, _| {})?;
    groups.retain(|_| keep.next().unwrap());
    debug_assert!(keep.next().is_none());
    Some(rows)
}

pub(super) fn prune_universe_backward_cone(
    problem: &mut SolverData<LocatedDualVar, UniverseVarId>,
    locations: &mut [LocationPricing],
    transport: &TransportPricingPool,
    store: &PrototypeStore,
) -> Option<AIndexSet<LocatedDualVar>> {
    // Consuming a capacity target can require *any* item on that planet.
    if transport.costs.validate().is_err()
        || problem.target.iter().any(|t| {
            t.coefficients
                .keys()
                .any(|key| matches!(key.flow, DualVar::RocketWeightCapacity))
        })
    {
        return None;
    }
    let supports = locations.iter().flat_map(|local| {
        let ctx = Context::new(store, &local.game);
        local.groups.iter().map(move |group| {
            let locate = move |v| LocatedDualVar::new(local.location.clone(), v);
            let (inputs, outputs) = pricing_group_io(group, &ctx);
            (
                inputs.into_iter().map(locate).collect(),
                outputs.into_iter().map(locate),
            )
        })
    });
    let (rows, mut keep) = prune(problem, supports, |row, target, push| {
        let DualVar::Item(item) = &row.flow else {
            return;
        };
        match &row.location {
            Location::Planet(_) => {
                if transport.can_drop_item(&row.location, item) {
                    push(LocatedDualVar::new(Location::Space, row.flow.clone()));
                }
                if target
                    && transport.planets.contains(&row.location)
                    && transport.can_export_item(item)
                {
                    push(LocatedDualVar::new(
                        row.location.clone(),
                        DualVar::RocketWeightCapacity,
                    ));
                }
            }
            Location::Space if transport.can_export_item(item) => {
                for planet in &transport.planets {
                    push(LocatedDualVar::new(planet.clone(), row.flow.clone()));
                    push(LocatedDualVar::new(
                        planet.clone(),
                        DualVar::RocketWeightCapacity,
                    ));
                }
            }
            Location::Space => {}
        }
    })?;
    for local in locations {
        local.groups.retain(|_| keep.next().unwrap());
    }
    debug_assert!(keep.next().is_none());
    Some(rows)
}

/// The unretained columns can all be set to zero: they contribute to no
/// target, cannot supply a retained input, and dropping their consumption
/// only increases free surplus. No negative cost or fixed column is allowed.
/// The iterator preserves the order of the supplied pricing groups.
fn prune<I: ItemIdent, R: ItemIdent, O: IntoIterator<Item = I>>(
    problem: &mut SolverData<I, R>,
    groups: impl Iterator<Item = (Vec<I>, O)>,
    extra_inputs: impl Fn(&I, bool, &mut dyn FnMut(I)),
) -> Option<(AIndexSet<I>, std::vec::IntoIter<bool>)> {
    if problem.strict_sink
        || problem.target.is_empty()
        || problem
            .flows
            .values()
            .any(|s| s.cost < 0.0 || !s.cost.is_finite() || s.fixed.is_some())
        || problem
            .sources
            .values()
            .chain(problem.sinks.values())
            .any(|&c| c < 0.0 || !c.is_finite())
    {
        return None;
    }
    let mut targets = AIndexSet::default();
    for target in &problem.target {
        for (item, &coefficient) in &target.coefficients {
            // Membership in a target expression overrides ordinary balance
            // even on zero-weight terms or normally unbalanced indicators.
            if coefficient == 0.0 || problem.unconstrained.contains(item) {
                return None;
            }
            targets.insert(item.clone());
        }
    }
    if targets.is_empty() {
        return None;
    }

    // One dense index across seed columns followed by delayed groups.
    let mut producers = AIndexMap::<I, Vec<usize>>::default();
    let mut inputs = Vec::with_capacity(problem.flows.len() + groups.size_hint().0);
    for spec in problem.flows.values() {
        if inputs.len() % 1024 == 0 && metatorio_solver::control::check_cancelled().is_err() {
            return None;
        }
        let mut consumed = Vec::new();
        for (key, &rate) in &spec.coefficients {
            if rate == 0.0 || problem.unconstrained.contains(key) {
                continue;
            }
            let exact = problem.exact_balance.contains(key);
            if rate < 0.0 || exact {
                consumed.push(key.clone());
            }
            if rate > 0.0 || exact || targets.contains(key) {
                producers.entry(key.clone()).or_default().push(inputs.len());
            }
        }
        inputs.push(consumed);
    }
    for (mut consumed, produced) in groups {
        if inputs.len() % 1024 == 0 && metatorio_solver::control::check_cancelled().is_err() {
            return None;
        }
        for key in &consumed {
            if targets.contains(key) || problem.exact_balance.contains(key) {
                producers.entry(key.clone()).or_default().push(inputs.len());
            }
        }
        for key in produced
            .into_iter()
            .filter(|k| !problem.unconstrained.contains(k))
        {
            if problem.exact_balance.contains(&key) {
                consumed.push(key.clone());
            }
            producers.entry(key).or_default().push(inputs.len());
        }
        inputs.push(consumed);
    }

    let mut useful = targets.clone();
    let mut queue: VecDeque<_> = targets.iter().cloned().collect();
    let mut keep = vec![false; inputs.len()];
    while let Some(row) = queue.pop_front() {
        let mut push = |key: I| {
            if !problem.unconstrained.contains(&key) && useful.insert(key.clone()) {
                queue.push_back(key);
            }
        };
        if let Some(columns) = producers.get(&row) {
            for &index in columns {
                if !keep[index] {
                    keep[index] = true;
                    for key in std::mem::take(&mut inputs[index]) {
                        push(key);
                    }
                }
            }
        }
        extra_inputs(&row, targets.contains(&row), &mut push);
    }

    let mut keep = keep.into_iter();
    problem.flows.retain(|_, _| keep.next().unwrap());
    problem.sources.retain(|k, _| useful.contains(k));
    problem.sinks.retain(|k, _| {
        targets.contains(k) || (useful.contains(k) && problem.exact_balance.contains(k))
    });
    Some((useful, keep))
}
