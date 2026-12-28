//! Reuse a HiGHS model only for numerically identical constraint matrices and bounds.
//! A native Model is !Send. Keep it on one worker even when successive edit
//! snapshots run on different blocking threads.
use super::{ParsedRow, ResolutionError, VariableDefinition, backend, native};
use crate::control::{CancellationToken, check_cancelled, current_token};
use highs::Model;
use std::sync::{Mutex, mpsc};

pub(super) struct Matrix {
    pub defs: Vec<VariableDefinition>,
    pub objective: Vec<(usize, f64)>,
    pub rows: Vec<ParsedRow>,
}

impl Matrix {
    fn compatible(&self, next: &Self) -> bool {
        self.defs == next.defs
            && self.objective.len() == next.objective.len()
            && self
                .objective
                .iter()
                .zip(&next.objective)
                .all(|(a, b)| a.0 == b.0)
            && self.rows.len() == next.rows.len()
            && self
                .rows
                .iter()
                .zip(&next.rows)
                .all(|(a, b)| a.is_equality == b.is_equality && a.terms == b.terms)
    }

    fn build(&self) -> Result<Model, ResolutionError> {
        // Empty rows are handled on the ordinary path, so native indices match.
        debug_assert!(self.rows.iter().all(|r| !r.terms.is_empty()));
        backend::highs_model(&self.defs, &self.objective, &self.rows)
    }

    fn update(&self, old: &Self, mut model: Model) -> Option<Model> {
        // A warm model retains its solver options. Do not carry a basis
        // across a change of units or apply yesterday's scale to a new RHS.
        if !old.compatible(self)
            || super::BoundScale::for_lp(&self.defs, &self.rows).exponent()
                != super::BoundScale::for_lp(&old.defs, &old.rows).exponent()
        {
            return None;
        }
        for (index, (a, b)) in old.rows.iter().zip(&self.rows).enumerate() {
            if a.rhs == b.rhs {
                continue;
            }
            let lower = if b.is_equality {
                b.rhs
            } else {
                f64::NEG_INFINITY
            };
            native::bounds("row", index, VariableDefinition::new(lower, b.rhs)).ok()?;
            let row = index.try_into().ok()?;
            // SAFETY: exclusive, live model; row counts and order were checked
            // above. A failed partial update discards this entire model.
            let status =
                unsafe { highs_sys::Highs_changeRowBounds(model.as_mut_ptr(), row, lower, b.rhs) };
            if status != highs_sys::STATUS_OK {
                return None;
            }
        }
        for (&(column, cost), &(_, previous)) in self.objective.iter().zip(&old.objective) {
            if cost == previous {
                continue;
            }
            native::cost(column, cost).ok()?;
            let column = column.try_into().ok()?;
            // SAFETY: variable indices were validated before dispatch. The
            // matching definitions preserve the native column numbering.
            let status =
                unsafe { highs_sys::Highs_changeColCost(model.as_mut_ptr(), column, cost) };
            if status != highs_sys::STATUS_OK {
                return None;
            }
        }
        Some(model)
    }

    fn finish(&self, values: Vec<f64>) -> (Vec<f64>, f64) {
        let cost = self.objective.iter().map(|&(i, c)| c * values[i]).sum();
        (values, cost)
    }

    fn cold(&self) -> Result<Output, ResolutionError> {
        let values = backend::solve(
            super::LpSolver::Highs,
            &self.defs,
            &self.objective,
            &self.rows,
        )?;
        Ok(self.finish(values))
    }
}

type Output = (Vec<f64>, f64);
type Request = (
    Matrix,
    Option<CancellationToken>,
    mpsc::Sender<Result<Output, ResolutionError>>,
);

/// One bounded native model slot shared by consecutive interactive snapshots.
#[derive(Default, Debug)]
pub struct EditSession {
    worker: Mutex<Option<mpsc::Sender<Request>>>,
    #[cfg(test)]
    hits: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl EditSession {
    fn optimize(model: Model) -> Result<(Vec<f64>, Model), ResolutionError> {
        check_cancelled().map_err(ResolutionError::Str)?;
        // SAFETY: this worker exclusively owns the idle model.
        unsafe { highs_sys::Highs_zeroAllClocks(model.as_ptr()) };
        let solved = backend::highs_optimum(model)?;
        let values = solved.get_solution().columns().to_vec();
        Ok((values, Model::from(solved)))
    }

    fn run(
        cached: &mut Option<(Matrix, Model)>,
        next: Matrix,
        #[cfg(test)] hits: &std::sync::atomic::AtomicUsize,
    ) -> Result<Output, ResolutionError> {
        check_cancelled().map_err(ResolutionError::Str)?;
        let warm = cached
            .take()
            .and_then(|(old, model)| next.update(&old, model));
        let reused = warm.is_some();
        let result = warm
            .map_or_else(|| next.build(), Ok)
            .and_then(Self::optimize);
        check_cancelled().map_err(ResolutionError::Str)?;
        match result {
            Ok((mut values, model)) => {
                if super::witness::certify(
                    &next.defs,
                    &next.rows,
                    &mut values,
                    None,
                    &next.objective,
                )
                .is_err()
                {
                    return next.cold();
                }
                #[cfg(test)]
                if reused {
                    hits.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                let out = next.finish(values);
                *cached = Some((next, model));
                Ok(out)
            }
            // Reconfirm failed warm solves independently. A cold matrix
            // that needs a change of column units must not enter the cache:
            // its basis and update coordinates differ from this edit.
            Err(ResolutionError::UnsupportedModel(_)) => next.cold(),
            Err(_) if reused => next.cold(),
            Err(error) => Err(error),
        }
    }

    pub(super) fn solve(&self, matrix: Matrix) -> Result<Output, ResolutionError> {
        // Concurrent factories must not queue behind a slow solve. At most one
        // model is retained per session; dropping the runtime closes the channel.
        let Ok(mut worker) = self.worker.try_lock() else {
            return matrix.cold();
        };
        let (reply, answer) = mpsc::channel();
        if worker.is_none() {
            let (tx, rx) = mpsc::channel::<Request>();
            #[cfg(test)]
            let hits = self.hits.clone();
            let started = std::thread::Builder::new()
                .name("highs-edits".into())
                .spawn(move || {
                    let mut cached: Option<(Matrix, Model)> = None;
                    while let Ok((next, token, reply)) = rx.recv() {
                        let solve = || {
                            Self::run(
                                &mut cached,
                                next,
                                #[cfg(test)]
                                &hits,
                            )
                        };
                        let out = match token {
                            Some(token) => token.scope(solve),
                            None => solve(),
                        };
                        let _ = reply.send(out);
                    }
                });
            if started.is_err() {
                return matrix.cold();
            }
            *worker = Some(tx);
        }
        if let Err(mpsc::SendError((matrix, _, _))) =
            worker
                .as_ref()
                .unwrap()
                .send((matrix, current_token(), reply))
        {
            *worker = None;
            return matrix.cold();
        }
        answer.recv().unwrap_or_else(|_| {
            *worker = None;
            Err(ResolutionError::Other("HiGHS edit worker stopped"))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lp::{LpSolver, solve_for_edit};
    use crate::lp_model::{Expression, ProblemVariables, variable};
    use std::sync::atomic::Ordering;

    #[test]
    fn edits_match_cold_solves_across_threads_failures_and_structural_changes() {
        let session = EditSession::default();
        let solve = |amount: f64, price: f64, yield_: f64, cap: f64, limit: f64, session| {
            let mut vars = ProblemVariables::new();
            let x = vars.add(variable().min(0).max(cap));
            let y = vars.add(variable().min(0));
            let rows = vec![(yield_ * x + y).eq(amount), Expression::from(x).leq(limit)];
            solve_for_edit(price * x + 3.0 * y, rows, vars, LpSolver::Highs, session)
                .map(|sol| (sol.value(x), sol.value(y), sol.cost))
        };
        for (amount, price, yield_, cap, limit, hits) in [
            (4., 1., 1., 10., 5., 0),
            (8., 1., 1., 10., 5., 1),
            (8., 1., 1., 10., 2., 2),
            (8., 4., 1., 10., 2., 3),
            (4., 1., 1., 10., 5., 4),
            (4., 1., 2., 10., 5., 4),
            (4., 1., 2., 1., 5., 4),
            (-1., 1., 2., 1., 5., 4),
            (8., 1., 2., 1., 5., 4),
            (0., 1., 2., 1., 5., 5),
        ] {
            let cold = solve(amount, price, yield_, cap, limit, None);
            let actual = std::thread::scope(|s| {
                s.spawn(|| solve(amount, price, yield_, cap, limit, Some(&session)))
                    .join()
                    .unwrap()
            });
            assert_eq!(actual, cold);
            assert_eq!(session.hits.load(Ordering::Relaxed), hits);
        }
        // An unrelated concurrent job takes the normal path without waiting.
        let _busy = session.worker.lock().unwrap();
        assert_eq!(solve(5., 1., 1., 10., 5., Some(&session)), Ok((5., 0., 5.)));
    }

    #[test]
    fn changing_demand_across_twelve_decades_matches_the_physical_chain() {
        let session = EditSession::default();
        for demand in [1., 1e-6, 1.2e-6, 1e-12, 1e9, 1e-3, 1e-6, 1.] {
            for reuse in [None, Some(&session)] {
                let mut vars = ProblemVariables::new();
                let x = vars.add(variable().min(0.));
                let y = vars.add(variable().min(0.));
                let point = solve_for_edit(
                    1. * x + 100. * y,
                    vec![(1. * x).eq(demand), (1e-5 * x - y).leq(0.)],
                    vars,
                    LpSolver::Highs,
                    reuse,
                )
                .unwrap();
                assert!((point.value(x) / demand - 1.).abs() < 1e-10);
                assert!((point.value(y) / demand - 1e-5).abs() < 1e-14);
                assert!((point.cost / demand - 1.001).abs() < 1e-10);
            }
        }
    }

    #[test]
    fn worker_observes_cancellation_and_restores_its_scope() {
        let session = EditSession::default();
        let problem = || Matrix {
            defs: vec![variable().min(0)],
            objective: vec![(0, 1.0)],
            rows: vec![ParsedRow {
                terms: vec![(0, 1.0)],
                is_equality: true,
                rhs: 2.0,
            }],
        };
        let token = CancellationToken::default();
        token.cancel();
        let cancelled = token.scope(|| session.solve(problem()));
        assert!(
            matches!(cancelled, Err(ResolutionError::Str(message)) if message.contains("cancelled"))
        );
        assert_eq!(session.solve(problem()).unwrap().1, 2.0);
    }

    #[test]
    fn constant_only_rows_do_not_shift_native_indices() {
        let session = EditSession::default();
        for rhs in [0., 1., 0.] {
            let mut vars = ProblemVariables::new();
            let x = vars.add(variable().min(0));
            let result = solve_for_edit(
                x.into(),
                vec![Expression::default().eq(rhs), Expression::from(x).eq(2.)],
                vars,
                LpSolver::Highs,
                Some(&session),
            )
            .map(|s| s.cost);
            assert_eq!(
                result,
                if rhs == 0.0 {
                    Ok(2.)
                } else {
                    Err(ResolutionError::Infeasible)
                }
            );
        }
    }
}
