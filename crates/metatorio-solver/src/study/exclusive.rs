//! Optional nonconvex search over pairs of nonnegative columns.
//! Each pair may have at most one nonzero member. All bounds remain in force.
use super::{
    EditSession, Error, LpSolution, PreparedLp, Row, Study, Variable, cancelled, solve_primal,
};
use std::borrow::Cow;

impl Study {
    pub(super) fn check_pairs(&self, pairs: &[[Variable; 2]]) -> Result<(), Error> {
        for &[a, b] in pairs {
            if a == b {
                return Err(Error::Other("a pair requires distinct columns"));
            }
            for v in [a, b] {
                if self.base.column_bounds(v)?.lower < 0. {
                    return Err(Error::Other(
                        "this disjunction requires nonnegative variables",
                    ));
                }
            }
        }
        Ok(())
    }
    /// Minimize cost over the union of permitted faces. Fix a winning
    /// direction on this model so subsequent duals are local to it. Call
    /// after adding all budgets. Other objectives must select their own
    /// faces (see supported_frontier).
    pub fn select_face(
        &mut self,
        pairs: &[[Variable; 2]],
        session: Option<&EditSession>,
    ) -> Result<LpSolution, Error> {
        if pairs.is_empty() {
            return self.solve(session);
        }
        self.check_pairs(pairs)?;
        let (solution, _) = self.with_balance_retry(|base, skip| {
            let solution = minimize(base.clone(), session, skip, pairs)?;
            self.check_limits(&solution)?;
            Ok(solution)
        })?;
        for pair @ &[a, b] in pairs {
            let i = if solution.value(a) <= 0. {
                0
            } else if solution.value(b) <= 0. {
                1
            } else {
                return Err(Error::Other(
                    "both members of an exclusive pair are nonzero",
                ));
            };
            self.constrain(&self.metric([(pair[i], 1.)])?, Row::AtMost(0.), None)?;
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
        return solve_primal(Cow::Owned(lp), session, skip);
    }
    minimize_with(&mut lp, pairs, |node| {
        solve_primal(Cow::Borrowed(node), session, skip)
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
        join(a.index(), b.index());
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
            .entry(root(&mut parent, pair[0].index()))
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
            if point.value(zero) > 0. || lp.defs[zero.index()].get_min() > 0. {
                return Err(Error::Other("互斥活动同时非零"));
            }
            lp.defs[zero.index()] = lp.defs[zero.index()].clone().max(0.);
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
                lp.defs[v.index()] = definition;
                continue;
            }
            Step::Block(v) => {
                if lp.defs[v.index()].get_min() > 0. {
                    continue;
                }
                let definition = lp.defs[v.index()].clone();
                lp.defs[v.index()] = definition.clone().max(0.);
                work.push(Step::Restore(v, definition));
                solve(lp)
            }
            Step::Root(r) => r,
        };
        let unresolved = |[a, b]: &&[Variable; 2]| {
            lp.defs[a.index()].get_max() > 0. && lp.defs[b.index()].get_max() > 0.
        };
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
    use crate::matrix::{Bounds, Matrix};

    #[test]
    fn disconnected_directions_take_two_children_each_instead_of_a_product() {
        const N: usize = 15;
        let mut lp = Matrix::new();
        let mut vars = Vec::new();
        for _ in 0..N {
            let [a, b, c] = [1., 1., 4.].map(|cost| lp.column(Bounds::NONNEGATIVE, cost).unwrap());
            lp.row(Bounds::fixed(1.), [(a, 1.), (b, 1.), (c, 1.)])
                .unwrap();
            vars.push([a, b]);
        }
        let mut model = Study::new(lp, crate::LpSolver::default()).unwrap();
        for &pair in &vars {
            for v in pair {
                model
                    .constrain(&model.metric([(v, 1.)]).unwrap(), Row::AtMost(0.6), None)
                    .unwrap();
            }
        }
        let mut calls = 0;
        let sol = minimize_with(&mut model.base.clone(), &vars, |node| {
            calls += 1;
            solve_primal(Cow::Borrowed(node), None, false)
        })
        .unwrap();
        assert!((sol.cost - 2.2 * N as f64).abs() < 1e-7);
        assert_eq!(calls, 1 + 2 * N);

        // A shared budget, however, really does couple the first two.
        model
            .constrain(
                &model.metric([(vars[0][0], 1.), (vars[1][0], 1.)]).unwrap(),
                Row::AtMost(0.7),
                None,
            )
            .unwrap();
        let blocks = independent_blocks(&model.base, &vars).unwrap();
        assert_eq!(blocks.len(), N - 1);
        assert_eq!(blocks[0], vars[..2]);
        let sol = model.select_face(&vars, None).unwrap();
        assert!((sol.cost - 2.2 * N as f64).abs() < 1e-7);
    }
}
