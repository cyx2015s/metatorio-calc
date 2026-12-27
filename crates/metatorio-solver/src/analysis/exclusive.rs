//! An optional pair of mutually exclusive nonnegative activities (SOS1).
//! Only the caller that requests this operation pays for branching. Ordinary
//! SolverData, LP assembly, backend implementations and pricing stay linear.
use super::{
    EditSession, Error, ItemIdent, LpSolution, Model, PreparedLp, Row, Variable, cancelled,
    solve_primal,
};

impl<I: ItemIdent, R: ItemIdent> Model<I, R> {
    pub(super) fn pair_indices(&self, pairs: &[[R; 2]]) -> Result<Vec<[Variable; 2]>, Error> {
        let index = |id: &R| {
            self.activities
                .get(id)
                .copied()
                .ok_or_else(|| Error::Str(format!("互斥约束引用了不存在的活动 {id:?}")))
        };
        pairs
            .iter()
            .map(|[a, b]| {
                if a == b {
                    return Err(Error::Other("互斥约束需要两个不同的活动"));
                }
                Ok([index(a)?, index(b)?])
            })
            .collect()
    }

    /// Minimize cost over the union of permitted faces. Fix a winning
    /// direction on this model so subsequent duals are local to it. Call
    /// after adding all budgets. Other objectives must select their own
    /// faces (see supported_frontier).
    pub fn select_face(
        &mut self,
        pairs: &[[R; 2]],
        session: Option<&EditSession>,
    ) -> Result<LpSolution, Error> {
        if pairs.is_empty() {
            return self.solve(session);
        }
        let indices = self.pair_indices(pairs)?;
        let (solution, _) = self.with_balance_retry(|base, skip| {
            let solution = minimize(base.clone(), session, skip, &indices)?;
            self.check_limits(&solution)?;
            Ok(solution)
        })?;
        for (pair, [a, b]) in pairs.iter().zip(indices) {
            let i = if solution.value(a) <= 0. {
                0
            } else if solution.value(b) <= 0. {
                1
            } else {
                return Err(Error::Other("互斥活动同时非零"));
            };
            self.activity_row(Row::AtMost(0.), [(pair[i].clone(), 1.)])?;
        }
        Ok(solution)
    }
}

/// A relaxed optimum is a lower bound, and a certificate when it already
/// satisfies every pair. An unbounded relaxation must still be split. A
/// numerical/backend error is never a proof that a branch is infeasible.
pub(super) fn minimize(
    mut lp: PreparedLp,
    session: Option<&EditSession>,
    skip: bool,
    pairs: &[[Variable; 2]],
) -> Result<LpSolution, Error> {
    if pairs.is_empty() {
        return solve_primal(lp, session, skip);
    }
    minimize_with(&mut lp, pairs, |node| {
        solve_primal(node.clone(), session, skip)
    })
}

type Pair = [Variable; 2];

fn violated(pair: Pair, point: &LpSolution) -> bool {
    pair.iter().all(|&v| point.value(v) > 0.)
}

/// A constraint can couple different directions, even when it is just a
/// frontier endpoint lock. Partition the actual LP after all such rows
/// are present. Objective terms are additive; they never join components.
fn independent_blocks(lp: &PreparedLp, pairs: &[Pair]) -> Result<Vec<Vec<Pair>>, Error> {
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while i != parent[i] {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    let mut parent = (0..lp.defs.len()).collect::<Vec<_>>();
    let mut join = |a, b| {
        let (a, b) = (root(&mut parent, a), root(&mut parent, b));
        parent[a.max(b)] = a.min(b);
    };
    for &[a, b] in pairs {
        join(a.0, b.0);
    }
    for (i, row) in lp.rows.iter().enumerate() {
        if i.is_multiple_of(4096) {
            cancelled()?;
        }
        let mut vars = row.terms.iter().filter(|(_, c)| *c != 0.).map(|&(i, _)| i);
        if let Some(first) = vars.next() {
            for next in vars {
                join(first, next);
            }
        }
    }
    let mut blocks = crate::AIndexMap::<usize, Vec<Pair>>::default();
    for &pair in pairs {
        blocks
            .entry(root(&mut parent, pair[0].0))
            .or_default()
            .push(pair);
    }
    Ok(blocks.into_values().collect())
}

/// A bounded relaxed optimum already solves every independent block.
/// Lock one optimal direction per pair in each completed block. The
/// resulting point is the next block's root optimum. This avoids taking
/// a Cartesian product across disconnected sites. Keep an unbounded
/// relaxation together until its feasibility is known.
fn minimize_with(
    lp: &mut PreparedLp,
    pairs: &[Pair],
    mut solve: impl FnMut(&PreparedLp) -> Result<LpSolution, Error>,
) -> Result<LpSolution, Error> {
    let mut optimum = solve(lp);
    if let Ok(s) = &optimum
        && !pairs.iter().any(|&p| violated(p, s))
    {
        return optimum;
    }
    if pairs.len() <= 1 || optimum.is_err() {
        return search(lp, pairs, optimum, &mut solve);
    }
    for block in independent_blocks(lp, pairs)? {
        let point = search(lp, &block, optimum, &mut solve)?;
        for [a, b] in block {
            let zero = if point.value(a) <= 0. { a } else { b };
            if point.value(zero) > 0. || lp.defs[zero.0].get_min() > 0. {
                return Err(Error::Other("互斥活动同时非零"));
            }
            lp.defs[zero.0] = lp.defs[zero.0].clone().max(0.);
        }
        optimum = Ok(point);
    }
    optimum
}

fn search(
    lp: &mut PreparedLp,
    pairs: &[Pair],
    root: Result<LpSolution, Error>,
    solve: &mut impl FnMut(&PreparedLp) -> Result<LpSolution, Error>,
) -> Result<LpSolution, Error> {
    enum Step {
        Root(Result<LpSolution, Error>),
        Block(Variable),
        Restore(Variable, crate::lp_model::VariableDefinition),
    }
    let mut best: Option<LpSolution> = None;
    let mut work = vec![Step::Root(root)];
    while let Some(step) = work.pop() {
        cancelled()?;
        let value = match step {
            Step::Restore(v, definition) => {
                lp.defs[v.0] = definition;
                continue;
            }
            Step::Block(v) => {
                if lp.defs[v.0].get_min() > 0. {
                    continue;
                }
                let definition = lp.defs[v.0].clone();
                lp.defs[v.0] = definition.clone().max(0.);
                work.push(Step::Restore(v, definition));
                solve(lp)
            }
            Step::Root(r) => r,
        };
        let unresolved =
            |[a, b]: &&[Variable; 2]| lp.defs[a.0].get_max() > 0. && lp.defs[b.0].get_max() > 0.;
        let &[a, b] = match value {
            Ok(s) => {
                if !s.cost.is_finite() {
                    return Err(Error::Other("互斥约束下的目标值非有限数"));
                }
                if best.as_ref().is_some_and(|old| old.cost <= s.cost) {
                    continue;
                }
                let Some(pair) = pairs.iter().filter(unresolved).find(|&&p| violated(p, &s)) else {
                    best = Some(s);
                    continue;
                };
                pair
            }
            Err(Error::Infeasible) => continue,
            Err(Error::Unbounded) => pairs.iter().find(unresolved).ok_or(Error::Unbounded)?,
            Err(error) => return Err(error),
        };
        work.push(Step::Block(b));
        work.push(Step::Block(a));
    }
    best.ok_or(Error::Infeasible)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SolverData;

    #[test]
    fn disconnected_directions_take_two_children_each_instead_of_a_product() {
        const N: usize = 15;
        let target = (0..N).map(|i| (i, 1.)).collect();
        let rows = (0..N)
            .flat_map(|i| {
                [1., 1., 4.]
                    .into_iter()
                    .enumerate()
                    .map(move |(j, c)| (3 * i + j, ([(i, 1.)].into_iter().collect(), c)))
            })
            .collect();
        let mut model = Model::new(SolverData::new_simple(target, rows)).unwrap();
        let mut pairs = Vec::new();
        for i in 0..N {
            for k in [3 * i, 3 * i + 1] {
                model.activity_row(Row::AtMost(0.6), [(k, 1.)]).unwrap();
            }
            pairs.push([3 * i, 3 * i + 1]);
        }
        let vars = model.pair_indices(&pairs).unwrap();
        let mut calls = 0;
        let sol = minimize_with(&mut model.base.clone(), &vars, |node| {
            calls += 1;
            solve_primal(node.clone(), None, false)
        })
        .unwrap();
        assert!((sol.cost - 2.2 * N as f64).abs() < 1e-7);
        assert_eq!(calls, 1 + 2 * N);

        // A shared budget, however, really does couple the first two.
        model
            .activity_row(Row::AtMost(0.7), [(0, 1.), (3, 1.)])
            .unwrap();
        let blocks = independent_blocks(&model.base, &vars).unwrap();
        assert_eq!(blocks.len(), N - 1);
        assert_eq!(blocks[0], vars[..2]);
        let sol = model.select_face(&pairs, None).unwrap();
        assert!((sol.cost - 2.2 * N as f64).abs() < 1e-7);
    }

    fn rays(rows: &[(&'static str, f64, f64)], target: f64) -> Model<&'static str, &'static str> {
        Model::new(SolverData::new_simple(
            [("x", target)].into_iter().collect(),
            rows.iter()
                .map(|&(id, a, c)| (id, ([("x", a)].into_iter().collect(), c)))
                .collect(),
        ))
        .unwrap()
    }

    #[test]
    fn an_unbounded_relaxation_can_have_a_bounded_physical_optimum() {
        let mut m = rays(&[("a", 1., -2.), ("b", -1., 1.)], 1.);
        assert!(matches!(m.solve(None), Err(Error::Unbounded)));
        let solution = m.select_face(&[["a", "b"]], None).unwrap();
        assert_eq!(solution.cost, -2.);
        assert_eq!(m.solve(None).unwrap().cost, -2.);
        let mut with_other_ray = rays(&[("a", 1., -2.), ("b", -1., 1.), ("c", -1., 1.)], 1.);
        assert!(matches!(
            with_other_ray.select_face(&[["a", "b"]], None),
            Err(Error::Unbounded)
        ));
    }

    #[test]
    fn each_direction_preserves_existing_limits_and_local_marginals() {
        let mut m = rays(&[("a", 1., 1.), ("b", 1., 2.), ("c", 1., 4.)], 1.);
        for id in ["a", "b"] {
            m.activity_row(Row::AtMost(0.6), [(id, 1.)]).unwrap();
        }
        let cost = m.solve(None).unwrap().cost;
        assert!((cost - 1.4).abs() < 1e-8);
        let solution = m.select_face(&[["a", "b"]], None).unwrap();
        assert!((solution.cost - 2.2).abs() < 1e-8);
        let prices = m.sensitivity().unwrap();
        assert!((prices.dual_cost - 2.2).abs() < 1e-8);
        assert!((prices.targets[0] - 4.).abs() < 1e-8);
    }

    #[test]
    fn overlapping_pairs_can_close_every_face_without_affecting_the_base() {
        let mut m = rays(&[("a", 1., 1.), ("b", 1., 2.), ("c", 1., 4.)], 1.);
        for id in ["a", "b", "c"] {
            m.activity_row(Row::AtMost(0.6), [(id, 1.)]).unwrap();
        }
        assert!(m.select_face(&[["absent", "b"]], None).is_err());
        assert!(m.select_face(&[["a", "a"]], None).is_err());
        assert!(matches!(
            m.select_face(&[["a", "b"], ["b", "c"], ["c", "a"]], None),
            Err(Error::Infeasible)
        ));
        assert!((m.solve(None).unwrap().cost - 1.4).abs() < 1e-8);
    }
}
