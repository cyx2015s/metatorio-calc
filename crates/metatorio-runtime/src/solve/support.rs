//! Conversions are defined on the coordinates observed in a scope.
//! An idle row can be the only witness of a cooling grade or an outlet
//! for unspent energy. Removing that row can change the feasible set.

use super::{ExpandedVarId, RuntimeError, check_solve_cancelled};
use crate::analysis::{Budget, metrics::Key};
use crate::document::{UniverseDocument, UniverseMechanicEntry};
use crate::id::MechanicId;
use metatorio_core::{DualVar, LocatedMechanic, Mechanic};
use metatorio_production::{BalanceModel, ProductionSolution};
use metatorio_solver::{AIndexMap, IndexKey, Sparse as Flow};

/// Each edge points to an observed resource and one real candidate
/// witnessing it. Intern grades because O(n²) cooling edges can share only
/// n destinations. Keep the complete key, including the location. Never
/// invent a grade or recipe by looking it up in the prototype store.
pub(crate) struct ConversionSupport<K, R> {
    edges: Vec<(R, usize)>,
    grades: Vec<(K, R)>,
}

impl<K: Key, R: IndexKey> ConversionSupport<K, R> {
    pub(crate) fn collect<'a>(
        problem: &'a BalanceModel<K, R>,
        routing: &'a super::combustion::Routing<K, R>,
        real: impl Fn(&R) -> bool,
    ) -> Result<Self, RuntimeError> {
        // Both native builders append conversions as a contiguous suffix.
        // Read it *before* CG defers/prunes any real candidates. A pure item
        // model needs no scan of real columns and no extra solve.
        let mut edges = Vec::new();
        let mut grades: AIndexMap<&K, Option<&R>> = AIndexMap::default();
        let owned = |key: &K| {
            problem
                .target
                .iter()
                .any(|t| t.coefficients.contains_key(key))
        };
        let mut record = |id: &R, key: &'a K| {
            let grade = if let Some(index) = grades.get_index_of(key) {
                index
            } else {
                if problem.sources.contains_key(key) || owned(key) {
                    return;
                }
                grades.insert_full(key, None).0
            };
            edges.push((id.clone(), grade));
        };
        // A metered surplus is subtracted before crossing the public
        // bridge. Its real discharge coordinate lives only on the receipt.
        for (id, key) in &routing.vent {
            if matches!(key.flow(), DualVar::ItemFuel { .. }) {
                record(id, key);
            }
        }
        for (i, (id, spec)) in problem.flows.iter().rev().enumerate() {
            if i.is_multiple_of(4096) {
                check_solve_cancelled()?;
            }
            if real(id) {
                break;
            }
            for (key, amount) in &spec.coefficients {
                match key.flow() {
                    // A fixed grade may feed a wider interval. In relaxed
                    // supply mode a missing input may itself be borrowed.
                    DualVar::Fluid {
                        temperature: [a, b],
                        ..
                    } if (*amount > 0. && a == b) || (*amount < 0. && !problem.strict_source) => {
                        record(id, key)
                    }
                    // Without a target on the supply, an ordinary fuel can
                    // already discard at its origin. With one, an unspent
                    // demand key may be the only outlet for a forced excess.
                    DualVar::ItemFuel {
                        has_burnt_result: false,
                        ..
                    } if *amount > 0.
                        && !problem.strict_sink
                        && spec.coefficients.keys().any(|s| {
                            matches!(
                                s.flow(),
                                DualVar::ItemFuelSupply {
                                    has_burnt_result: false,
                                    ..
                                }
                            ) && owned(s)
                        }) =>
                    {
                        record(id, key)
                    }
                    _ => {}
                }
            }
        }
        let mut remaining = grades.len();
        for (i, (id, spec)) in problem.flows.iter().enumerate() {
            if remaining == 0 {
                break;
            }
            if i.is_multiple_of(4096) {
                check_solve_cancelled()?;
            }
            for key in spec.coefficients.keys() {
                if let Some(slot) = grades.get_mut(key)
                    && slot.is_none()
                    && real(id)
                {
                    *slot = Some(id);
                    remaining -= 1;
                }
            }
        }
        let grades = grades
            .into_iter()
            .map(|(key, id)| {
                id.map(|id| (key.clone(), id.clone())).ok_or_else(|| {
                    RuntimeError::InvalidValue(format!("无法追溯资源转换的来源配置：{key:?}"))
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        edges.reverse();
        Ok(Self { edges, grades })
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.edges.is_empty()
    }

    pub(crate) fn needed<'a>(
        &'a self,
        active: impl Fn(&R) -> bool + 'a,
    ) -> impl Iterator<Item = &'a (K, R)> {
        self.edges
            .iter()
            .filter(move |(edge, _)| active(edge))
            .map(|(_, grade)| &self.grades[*grade])
    }

    pub(crate) fn active<'a>(&'a self, prim: &'a Flow<R>) -> impl Iterator<Item = &'a R> {
        self.needed(|id| prim.get(id).is_some_and(|q| *q > 0.))
            .filter_map(|(_, witness)| {
                // A live original column already preserves its observed grades.
                prim.get(witness)
                    .is_none_or(|q| *q <= 0.)
                    .then_some(witness)
            })
    }
}

/// Verify the actual compact document first. A direct cooling edge or an
/// already enabled manual configuration may make all witnesses unnecessary.
/// Only after a failed check do we restore candidates and try removing them
/// one by one. This yields an inclusion-minimal set, not a minimum set cover.
pub(super) fn certify<'a, M: Clone + PartialEq + 'a>(
    used: &mut Vec<M>,
    retained: impl Iterator<Item = &'a M>,
    witnesses: impl Iterator<Item = &'a M>,
    force_probe: bool,
    mut verify: impl FnMut(&[M]) -> Result<(), RuntimeError>,
) -> Result<usize, RuntimeError> {
    check_solve_cancelled()?;
    let mut witnesses = witnesses.peekable();
    if !force_probe && witnesses.peek().is_none() {
        return Ok(0);
    }
    let mut probe: Vec<M> = retained.cloned().collect();
    let only_selected = probe.is_empty();
    if !only_selected {
        for m in used.iter() {
            if !probe.contains(m) {
                probe.push(m.clone());
            }
        }
    }
    check_solve_cancelled()?;
    let proposed = if only_selected { &*used } else { &probe };
    let Err(first_error) = verify(proposed) else {
        check_solve_cancelled()?;
        return Ok(0);
    };
    check_solve_cancelled()?;
    if witnesses.peek().is_none() {
        return Err(first_error);
    }
    if only_selected {
        probe.clone_from(used);
    }
    let base = probe.len();
    for witness in witnesses {
        if !probe.contains(witness) {
            probe.push(witness.clone());
        }
    }
    if probe.len() == base {
        return Err(first_error);
    }
    verify(&probe)?;
    for i in (base..probe.len()).rev() {
        if probe.len() == base + 1 {
            break;
        }
        check_solve_cancelled()?;
        let trial = probe.remove(i);
        if verify(&probe).is_err() {
            probe.insert(i, trial);
        }
    }
    check_solve_cancelled()?;
    let count = probe.len() - base;
    used.extend(probe.into_iter().skip(base));
    Ok(count)
}

pub(crate) fn check_cost(cost: f64, expected: f64) -> Result<(), RuntimeError> {
    if cost.is_finite() && expected.is_finite() && (cost - expected).abs() <= 1e-7 * expected.abs()
    {
        Ok(())
    } else {
        Err(RuntimeError::InvalidValue(format!(
            "规划的回写成本不一致：{cost}，原候选成本 {expected}"
        )))
    }
}

/// A restricted master can balance a scarce ingredient only within
/// absolute tolerances. Verify its compact support in the actual output
/// order. Full solves have already checked the original rows, but a
/// negative load or an additional constraint still merits a second solve.
pub(crate) struct Expected {
    pub cost: f64,
    pub verify_support: bool,
}

pub(crate) fn factory<'a>(
    store: &metatorio_data::store::PrototypeStore,
    used: &mut Vec<Mechanic>,
    retained: impl Iterator<Item = &'a Mechanic>,
    witnesses: impl Iterator<Item = &'a Mechanic>,
    budgets: &[Budget],
    expected: Expected,
    build: impl Fn(&[Mechanic]) -> BalanceModel<DualVar, ExpandedVarId>,
) -> Result<usize, RuntimeError> {
    // Order can affect the numerical basis. Keep any necessary zero-load
    // witnesses at the end, in the same order as their successful probe.
    used.sort_by_key(|m| crate::document::MechanicKind::of(m) as u8);
    certify(
        used,
        retained,
        witnesses,
        expected.verify_support || !budgets.is_empty(),
        |entries| {
            let mut probe = build(entries);
            let routing = super::combustion::candidates(store, entries, &mut probe)?;
            let result = if budgets.is_empty() && !routing.ambiguous() {
                probe.solve()
            } else {
                crate::analysis::solve_candidate_budgets(
                    probe,
                    entries,
                    budgets,
                    &routing.exclusive,
                    |_| {},
                )?
            };
            match result {
                ProductionSolution::Solved { cost, .. } => check_cost(cost, expected.cost),
                ProductionSolution::NotSolved { description, .. } => Err(
                    RuntimeError::InvalidValue(format!("规划的回写配置无法重解：{description}")),
                ),
            }
        },
    )
}

pub(crate) fn universe<'a>(
    inputs: &crate::universe::UniverseInputs<'a>,
    used: &mut Vec<LocatedMechanic>,
    witnesses: impl Iterator<Item = &'a LocatedMechanic>,
    expected: Expected,
) -> Result<usize, RuntimeError> {
    use crate::universe::UniverseSolveStatus;
    let (_, project, doc, _) = inputs.parts();
    let retained = doc
        .mechanics
        .iter()
        .filter(|e| project.planning.preserve_existing_mechanics && e.enabled)
        .map(|e| &e.mechanic);
    certify(
        used,
        retained,
        witnesses,
        expected.verify_support || !doc.budgets.is_empty(),
        |entries| {
            let probe = UniverseDocument {
                id: doc.id,
                targets: doc.targets.clone(),
                target_expressions: doc.target_expressions.clone(),
                external_inputs: doc.external_inputs.clone(),
                budgets: doc.budgets.clone(),
                strict_source: true,
                strict_sink: doc.strict_sink,
                mechanics: entries
                    .iter()
                    .enumerate()
                    .map(|(i, mechanic)| UniverseMechanicEntry {
                        id: MechanicId(i as u64 + 1),
                        enabled: true,
                        mechanic: mechanic.clone(),
                    })
                    .collect(),
                ..Default::default()
            };
            let solved = crate::universe::solve_universe_probe(inputs, &probe)
                .map_err(RuntimeError::InvalidValue)?;
            match solved.status {
                UniverseSolveStatus::Solved { cost, .. } => check_cost(cost, expected.cost),
                UniverseSolveStatus::NotSolved { description, .. } => {
                    Err(RuntimeError::InvalidValue(format!(
                        "宇宙规划的回写配置无法重解：{description}"
                    )))
                }
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn no_dynamic_conversion_or_budget_needs_no_second_solve() {
        let mut flows = AIndexMap::default();
        let plate = DualVar::Item(metatorio_core::IdWithQuality::new("plate", "normal"));
        for id in 0..1024 {
            flows.insert(
                ExpandedVarId::Mechanic(MechanicId(id)),
                ([(plate.clone(), 1.)].into_iter().collect(), 1.),
            );
        }
        let problem = BalanceModel::new_simple(Flow::default(), flows);
        let checks = Cell::new(0);
        let conversions = ConversionSupport::collect(&problem, &Default::default(), |id| {
            checks.set(checks.get() + 1);
            id.mechanic().is_some()
        })
        .unwrap();
        assert_eq!(checks.get(), 1);
        let mut used = vec![ExpandedVarId::Mechanic(MechanicId(1))];
        let prim = Flow::default();
        let added = certify(
            &mut used,
            std::iter::empty(),
            conversions.active(&prim),
            false,
            |_| panic!("no compact solve on an ordinary item plan"),
        )
        .unwrap();
        assert_eq!(added, 0);
    }

    #[test]
    fn a_failed_probe_cannot_modify_the_selection_or_keep_redundant_witnesses() {
        let mut used = vec![1];
        assert!(
            certify(&mut used, [2].iter(), [3].iter(), false, |_| {
                Err(RuntimeError::InvalidOperation("missing temperature"))
            })
            .is_err()
        );
        assert_eq!(used, [1]);
        let count = certify(
            &mut used,
            [2].iter(),
            [3, 4, 5, 4].iter(),
            false,
            |entries| {
                if entries.contains(&2) && entries.contains(&4) {
                    Ok(())
                } else {
                    Err(RuntimeError::InvalidOperation("missing temperature"))
                }
            },
        )
        .unwrap();
        assert_eq!(count, 1);
        assert_eq!(used, [1, 4]);
    }
}
