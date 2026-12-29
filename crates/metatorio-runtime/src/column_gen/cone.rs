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
use metatorio_production::BalanceModel;
use metatorio_solver::{AIndexMap, AIndexSet, IndexKey};

use super::pricing::{PricingGroup, pricing_group_io};
use super::{CargoRoutes, LocationPricing};
use crate::solve::ExpandedVarId;
use crate::universe::UniverseVarId;
use metatorio_core::Transport;

pub(super) fn prune_single_factory_backward_cone(
    problem: &mut BalanceModel<DualVar, ExpandedVarId>,
    groups: &mut Vec<PricingGroup>,
    ctx: &Context,
) -> Option<AIndexSet<DualVar>> {
    let supports = groups.iter().map(|group| pricing_group_io(group, ctx));
    let (rows, mut keep) = prune(problem, supports, |_, _, _| false)?;
    groups.retain(|_| keep.next().unwrap());
    debug_assert!(keep.next().is_none());
    Some(rows)
}

pub(super) fn prune_universe_backward_cone(
    problem: &mut BalanceModel<LocatedDualVar, UniverseVarId>,
    locations: &mut [LocationPricing],
    transport: &mut CargoRoutes,
    store: &PrototypeStore,
    lifts: &crate::solve::rockets::Lifts,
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
        let ctx = lifts.context(store, &local.game);
        local.groups.iter().map(move |group| {
            let locate = move |v| LocatedDualVar::new(local.location.clone(), v);
            let (inputs, outputs) = pricing_group_io(group, &ctx);
            (
                inputs.into_iter().map(locate).collect(),
                outputs.into_iter().map(locate),
            )
        })
    });
    // With free surplus and no capacity target, an export outside this
    // closure can be deleted: remove its draw from the freight chain and
    // discard the same batch weight at the source. This also relieves W.
    // Keep every possible export producing a useful orbital item or
    // consuming a planet target, even if its output has no use.
    let mut exports = std::collections::HashMap::<_, AIndexSet<_>>::new();
    let (rows, mut keep) = prune(problem, supports, |row, target, push| {
        let DualVar::Item(item) = &row.flow else {
            // A transport column can also consume launch capacity.
            return matches!(row.flow, DualVar::RocketWeightCapacity)
                || crate::solve::rockets::freight_capacity(&row.flow).is_some();
        };
        let mut capacity = |location: &Location, push: &mut dyn FnMut(LocatedDualVar)| {
            exports
                .entry(location.clone())
                .or_default()
                .insert(item.clone());
            push(LocatedDualVar::new(
                location.clone(),
                DualVar::RocketWeightCapacity,
            ));
            if let Some(class) = transport.freight_class(item) {
                push(LocatedDualVar::new(
                    location.clone(),
                    crate::solve::rockets::freight(class),
                ));
            }
        };
        match &row.location {
            Location::Planet(_) => {
                if transport.can_offer(Transport::OrbitalDrop, &row.location, item) {
                    push(LocatedDualVar::new(Location::Space, row.flow.clone()));
                }
                if target && transport.can_offer(Transport::RocketExport, &row.location, item) {
                    capacity(&row.location, push);
                }
            }
            Location::Space => {
                for planet in &transport.planets {
                    if !transport.can_offer(Transport::RocketExport, planet, item) {
                        continue;
                    }
                    push(LocatedDualVar::new(planet.clone(), row.flow.clone()));
                    capacity(planet, push);
                }
            }
        }
        // Transport is priced separately from local production. Even a
        // purchase in orbit with no local recipe may supply a later drop.
        true
    })?;
    transport.useful_exports = Some(exports);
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
/// `extra_inputs` also tells us if a separately priced route can touch
/// the row. Call only without side constraints (including supply budgets).
fn prune<I: IndexKey, R: IndexKey, O: IntoIterator<Item = I>>(
    problem: &mut BalanceModel<I, R>,
    groups: impl Iterator<Item = (Vec<I>, O)>,
    mut extra_inputs: impl FnMut(&I, bool, &mut dyn FnMut(I)) -> bool,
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
    let mut shared = AIndexSet::default();
    for target in &problem.target {
        for (item, &coefficient) in &target.coefficients {
            if coefficient == 0. {
                continue;
            }
            if problem.unconstrained.contains(item) {
                return None;
            }
            if !targets.insert(item.clone()) {
                shared.insert(item.clone());
            }
        }
    }
    if targets.is_empty() {
        return None;
    }

    // One dense index across seed columns followed by delayed groups.
    let mut producers = AIndexMap::<I, Vec<usize>>::default();
    let mut inputs = Vec::with_capacity(problem.flows.len() + groups.size_hint().0);
    for spec in problem.flows.values() {
        if inputs.len() % 1024 == 0 && metatorio_tasks::check_cancelled().is_err() {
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
        if inputs.len() % 1024 == 0 && metatorio_tasks::check_cancelled().is_err() {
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
        let target = targets.contains(&row);
        if extra_inputs(&row, target, &mut push) && target {
            shared.insert(row);
        }
    }

    // Solve a disconnected, free purchase x = demand exactly. Keeping
    // e.g. a 1e12 bound here can exhaust the master's scaling range for a
    // separate 1e-9 factory. On a target, producers indexes BOTH signs of
    // all seed and delayed groups. No route, shared expression or side
    // row may refer to this variable. The final compact solve still uses
    // the original, complete document, including this supply and demand.
    problem.target.retain(|target| {
        if target.coefficients.len() == 1
            && let Some((key, &1.0)) = target.coefficients.first()
            && target.constant >= 0.
            && target.constant.is_finite()
            && problem.sources.get(key) == Some(&0.)
            && !problem.sinks.contains_key(key)
            && !shared.contains(key)
            && !producers.contains_key(key)
        {
            useful.swap_remove(key);
            return false;
        }
        true
    });

    let mut keep = keep.into_iter();
    problem.flows.retain(|_, _| keep.next().unwrap());
    problem.sources.retain(|k, _| useful.contains(k));
    problem.sinks.retain(|k, _| {
        targets.contains(k) || (useful.contains(k) && problem.exact_balance.contains(k))
    });
    Some((useful, keep))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eliminate_only_a_provably_isolated_free_purchase() {
        let keys = [
            "isolated", "seed", "consumed", "produced", "route", "shared", "negative", "paid",
            "sink", "weighted",
        ];
        let mut p = BalanceModel::new_simple(
            keys.map(|k| (k, 1e12)).into_iter().collect(),
            [(1u8, ([("seed", -1.)].into_iter().collect(), 1.))]
                .into_iter()
                .collect(),
        );
        p.sources = keys.map(|k| (k, 0.)).into_iter().collect();
        p.sources.insert("paid", 1.);
        p.sinks.insert("sink", 0.);
        p.target[6].constant = -1.;
        p.target[9].coefficients.insert("weighted", 2.);
        let mut expression = p.target[5].clone();
        expression.coefficients.insert("seed", 1.);
        p.target.push(expression);
        let mut expected = p.clone();
        expected.target.remove(0);
        expected.sources.shift_remove("isolated");
        let groups = [(vec!["consumed"], vec![]), (vec![], vec!["produced"])];
        let (useful, kept) =
            prune(&mut p, groups.into_iter(), |key, _, _| *key == "route").unwrap();
        assert!(!useful.contains("isolated"));
        assert!(kept.eq([true, true]));
        assert_eq!(p.sources, expected.sources);
        assert_eq!(p.sinks, expected.sinks);
        assert_eq!(p.flows.len(), 1);
        assert_eq!(p.target.len(), expected.target.len());
        for (actual, original) in p.target.iter().zip(expected.target.iter()) {
            assert_eq!(actual.coefficients, original.coefficients);
            assert_eq!(actual.constant, original.constant);
        }
    }
}
