//! A backward closure over signed supports, shared by both planning scopes.
//! Keep *either* direction of a target term. A negative demand, negative
//! coefficient, or a binding equality on a co-product may require a consumer.
//! For ordinary rows with free surplus, only retained inputs need providers.
//! A retained exact co-product also needs its consuming columns. Only follow
//! that edge once its producing column is needed, so unrelated components
//! with internal balances do not become roots of the search.

use std::collections::VecDeque;

use super::{ExpandedVarId, Failure, auction::Domain, failure::Gaps};
use metatorio_core::Resource;
use metatorio_production::{BalanceModel, IndexKey};
use metatorio_solver::{AIndexMap, AIndexSet};

type Model = BalanceModel<Resource, ExpandedVarId>;
type Ports = (Vec<Resource>, Vec<Resource>);

/// A search can publish ordinary signed groups or answer incidence queries
/// without materializing every possible edge. Both clients use the same signs.
/// A probe returns whether there is such an edge and visits its prerequisites.
type Probe<'a> = dyn Fn(&Resource, bool, &mut dyn FnMut(Resource)) -> Result<bool, Failure> + 'a;
pub(super) struct Graph<'a> {
    pub groups: Vec<Ports>,
    pub probe: Option<Box<Probe<'a>>>,
    pub can_cut: Option<Box<dyn Fn(&Model) -> bool + 'a>>,
}

impl Graph<'_> {
    pub fn groups(groups: Vec<Ports>) -> Self {
        Self {
            groups,
            probe: None,
            can_cut: None,
        }
    }
}

pub(super) struct Cut<'a> {
    pub keep: &'a [bool],
    pub rows: &'a AIndexSet<Resource>,
    pub bidirectional: &'a AIndexSet<Resource>,
}

pub(super) fn exclude_supported(
    domains: &[Box<dyn Domain + '_>],
    gaps: &mut Gaps,
) -> Result<(), Failure> {
    for domain in domains {
        if gaps.is_empty() {
            break;
        }
        let Some(graph) = domain.graph()? else {
            // A negative claim is stronger than infeasibility of this order.
            gaps.providers.clear();
            gaps.consumers.clear();
            break;
        };
        for (consumed, produced) in graph.groups {
            for key in consumed {
                gaps.consumers.swap_remove(&key);
            }
            for key in produced {
                gaps.providers.swap_remove(&key);
            }
        }
        if let Some(probe) = graph.probe {
            for (keys, output) in [(&mut gaps.providers, true), (&mut gaps.consumers, false)] {
                for i in (0..keys.len()).rev() {
                    if probe(&keys[i], output, &mut |_| {})? {
                        keys.swap_remove_index(i);
                    }
                }
            }
        }
    }
    Ok(())
}

pub(super) fn prune_backward_cone(
    problem: &mut Model,
    domains: &mut [Box<dyn Domain + '_>],
) -> Result<Option<AIndexSet<Resource>>, Failure> {
    if problem.strict_sink || problem.target.is_empty() {
        return Ok(None);
    }
    let mut groups = Vec::new();
    let mut sizes = Vec::with_capacity(domains.len());
    let mut probes = Vec::new();
    for domain in domains.iter() {
        let Some(graph) = domain.graph()? else {
            return Ok(None);
        };
        if graph.can_cut.is_some_and(|ok| !ok(problem)) {
            return Ok(None);
        }
        sizes.push(graph.groups.len());
        groups.extend(graph.groups);
        probes.extend(graph.probe);
    }
    let pruned = prune(problem, groups.into_iter(), |key, also_inputs, push| {
        let mut touches = false;
        for probe in &probes {
            touches |= probe(key, true, push)?;
            if also_inputs {
                touches |= probe(key, false, push)?;
            }
        }
        Ok(touches)
    })?;
    drop(probes);
    let Some((rows, keep)) = pruned else {
        return Ok(None);
    };
    let bidirectional = problem
        .target
        .iter()
        .flat_map(|term| term.coefficients.keys().cloned())
        .chain(problem.exact_balance.iter().cloned())
        .collect();
    let mut remaining = keep.as_slice();
    for (domain, n) in domains.iter_mut().zip(sizes) {
        let (keep, rest) = remaining.split_at(n);
        domain.freeze(Some(Cut {
            keep,
            rows: &rows,
            bidirectional: &bidirectional,
        }))?;
        remaining = rest;
    }
    Ok(Some(rows))
}

/// The unretained columns can all be set to zero: they contribute to no
/// target, cannot supply a retained input, and dropping their consumption
/// only increases free surplus. No negative cost or fixed column is allowed.
/// The iterator preserves the order of the supplied pricing groups.
/// `extra_inputs` also tells us if a separately indexed family can touch
/// the row. Call only without side constraints (including supply budgets).
fn prune<I: IndexKey, R: IndexKey, O: IntoIterator<Item = I>>(
    problem: &mut BalanceModel<I, R>,
    groups: impl Iterator<Item = (Vec<I>, O)>,
    mut extra_inputs: impl FnMut(&I, bool, &mut dyn FnMut(I)) -> Result<bool, Failure>,
) -> Result<Option<(AIndexSet<I>, std::vec::IntoIter<bool>)>, Failure> {
    if problem.strict_sink
        || problem.target.is_empty()
        || problem
            .activities
            .iter()
            .any(|s| s.cost < 0.0 || !s.cost.is_finite() || s.fixed.is_some())
        || problem
            .sources
            .values()
            .chain(problem.sinks.values())
            .any(|&c| c < 0.0 || !c.is_finite())
    {
        return Ok(None);
    }
    let mut targets = AIndexSet::default();
    let mut shared = AIndexSet::default();
    for target in &problem.target {
        for (item, &coefficient) in &target.coefficients {
            if coefficient == 0. {
                continue;
            }
            if problem.unconstrained.contains(item) {
                return Ok(None);
            }
            if !targets.insert(item.clone()) {
                shared.insert(item.clone());
            }
        }
    }
    if targets.is_empty() {
        return Ok(None);
    }

    // One dense index across seed columns followed by delayed groups.
    let mut producers = AIndexMap::<I, Vec<usize>>::default();
    let mut inputs = Vec::with_capacity(problem.activities.len() + groups.size_hint().0);
    for spec in problem.activities.iter() {
        if inputs.len() % 1024 == 0 && metatorio_tasks::check_cancelled().is_err() {
            return Ok(None);
        }
        let mut consumed = Vec::new();
        for (key, rate) in spec.terms() {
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
            return Ok(None);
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
        if extra_inputs(
            &row,
            target || problem.exact_balance.contains(&row),
            &mut push,
        )? && target
        {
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
    problem.activities.retain(|_| keep.next().unwrap());
    problem.sources.retain(|k, _| useful.contains(k));
    problem.sinks.retain(|k, _| {
        targets.contains(k) || (useful.contains(k) && problem.exact_balance.contains(k))
    });
    Ok(Some((useful, keep)))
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
        let (useful, kept) = prune(&mut p, groups.into_iter(), |key, _, _| Ok(*key == "route"))
            .unwrap()
            .unwrap();
        assert!(!useful.contains("isolated"));
        assert!(kept.eq([true, true]));
        assert_eq!(p.sources, expected.sources);
        assert_eq!(p.sinks, expected.sinks);
        assert_eq!(p.activities.len(), 1);
        assert_eq!(p.target.len(), expected.target.len());
        for (actual, original) in p.target.iter().zip(expected.target.iter()) {
            assert_eq!(actual.coefficients, original.coefficients);
            assert_eq!(actual.constant, original.constant);
        }
    }
}
