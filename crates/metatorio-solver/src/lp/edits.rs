//! Reuse a HiGHS model only for numerically identical constraint matrices and bounds.
//! A native Model is !Send. Keep it on one worker even when successive edit
//! snapshots run on different blocking threads.
use super::{LpSolution, PreparedLp, ResolutionError, VariableDefinition, backend, native};
use crate::control::{CancellationToken, check_cancelled, current_token};
use highs::Model;
use std::sync::{Arc, Mutex, Weak, mpsc};

fn change_rhs(model: &mut Model, index: usize, equality: bool, rhs: f64) -> Option<()> {
    let lower = if equality { rhs } else { f64::NEG_INFINITY };
    native::bounds("row", index, VariableDefinition::new(lower, rhs)).ok()?;
    let row = index.try_into().ok()?;
    // SAFETY: exclusive live model. A verified structure or a binding in the
    // same frozen matrix supplies this index. Discard any partial update.
    let status = unsafe { highs_sys::Highs_changeRowBounds(model.as_mut_ptr(), row, lower, rhs) };
    (status == highs_sys::STATUS_OK).then_some(())
}

impl PreparedLp {
    fn bound_exponent(&self) -> i32 {
        super::BoundScale::for_lp(&self.defs, &self.rows).exponent()
    }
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
        if !old.compatible(self) || self.bound_exponent() != old.bound_exponent() {
            return None;
        }
        for (index, (a, b)) in old.rows.iter().zip(&self.rows).enumerate() {
            if a.rhs == b.rhs {
                continue;
            }
            change_rhs(&mut model, index, b.is_equality, b.rhs)?;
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
}

/// A complete edit can change any coefficients. Parameters holds an
/// immutable problem, so a repeat can only change bound RHS values.
struct Trial {
    base: Arc<PreparedLp>,
    rhs: Vec<(usize, f64)>,
}

struct Cached {
    // Keep the identity, but do not keep an extra full base alive after a
    // caller drops its template. A matching coordinate Space is insufficient:
    // a branch or a frontier probe can change a matrix without reindexing it.
    origin: Weak<PreparedLp>,
    current: Arc<PreparedLp>,
    model: Model,
}

impl Trial {
    fn prepare(
        mut self,
        previous: Option<Cached>,
    ) -> (Arc<PreparedLp>, Weak<PreparedLp>, Option<Model>) {
        let origin = Arc::downgrade(&self.base);
        let (mut current, other, mut warm) = match previous {
            Some(old) if old.origin.ptr_eq(&origin) => (old.current, None, Some(old.model)),
            other => (self.base, other, None),
        };

        // Compare to the last *solved* RHS, not the frozen original. A
        // return to the original is an edit too. On first use with the
        // original RHS, share even the coefficients with the cached model.
        self.rhs.retain(|&(i, x)| current.rows[i].rhs != x);
        if !self.rhs.is_empty() {
            let before = warm.as_ref().map(|_| current.bound_exponent());
            let lp = Arc::make_mut(&mut current);
            for &(i, value) in &self.rhs {
                lp.rows[i].rhs = value;
            }
            warm = warm.and_then(|mut model| {
                if before != Some(lp.bound_exponent()) {
                    return None;
                }
                for (i, value) in self.rhs {
                    change_rhs(&mut model, i, lp.rows[i].is_equality, value)?;
                }
                Some(model)
            });
        }
        if let Some(old) = other {
            warm = current.update(&old.current, old.model);
        }
        (current, origin, warm)
    }

    fn cold(self) -> Result<LpSolution, ResolutionError> {
        self.prepare(None).0.solve_cold()
    }
}

type Request = (
    Trial,
    Option<CancellationToken>,
    mpsc::Sender<Result<LpSolution, ResolutionError>>,
);

/// One bounded native model slot shared by consecutive interactive snapshots.
#[derive(Default, Debug)]
pub struct EditSession {
    worker: Mutex<Option<mpsc::Sender<Request>>>,
    #[cfg(test)]
    hits: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl EditSession {
    fn optimize(model: Model) -> Result<highs::SolvedModel, ResolutionError> {
        check_cancelled().map_err(ResolutionError::Str)?;
        // SAFETY: this worker exclusively owns the idle model.
        unsafe { highs_sys::Highs_zeroAllClocks(model.as_ptr()) };
        crate::control::run_highs(model)
    }

    fn run(
        cached: &mut Option<Cached>,
        trial: Trial,
        #[cfg(test)] hits: &std::sync::atomic::AtomicUsize,
    ) -> Result<LpSolution, ResolutionError> {
        check_cancelled().map_err(ResolutionError::Str)?;
        let (next, origin, warm) = trial.prepare(cached.take());
        let reused = warm.is_some();
        let result = warm
            .map_or_else(|| next.build(), Ok)
            .and_then(Self::optimize);
        check_cancelled().map_err(ResolutionError::Str)?;
        // Only ordinary successful solves can seed edits. Leave bound units,
        // presolve confirmation and certificate recovery to the cold path.
        if result.as_ref().is_ok_and(backend::rejected_without_point) {
            drop(result);
            return next.solve_cold();
        }
        match result.and_then(backend::highs_optimum) {
            Ok(solved) => {
                let mut values = solved.get_solution().columns().to_vec();
                if super::witness::certify(
                    &next.defs,
                    &next.rows,
                    &mut values,
                    None,
                    &next.objective,
                )
                .is_err()
                {
                    drop(solved);
                    drop(values);
                    return next.solve_cold();
                }
                #[cfg(test)]
                if reused {
                    hits.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                let out = next.finish(values)?;
                *cached = Some(Cached {
                    origin,
                    current: next,
                    model: Model::from(solved),
                });
                Ok(out)
            }
            // Reconfirm failed warm solves independently. A cold matrix
            // that needs a change of column units must not enter the cache:
            // its basis and update coordinates differ from this edit.
            Err(ResolutionError::UnsupportedModel(_)) => next.solve_cold(),
            Err(_) if reused => next.solve_cold(),
            Err(error) => Err(error),
        }
    }

    pub(super) fn solve(&self, lp: PreparedLp) -> Result<LpSolution, ResolutionError> {
        self.submit(Trial {
            base: Arc::new(lp),
            rhs: Vec::new(),
        })
    }

    pub(crate) fn solve_parameters(
        &self,
        base: &Arc<PreparedLp>,
        rhs: Vec<(usize, f64)>,
    ) -> Result<LpSolution, ResolutionError> {
        // Bindings and vector width were checked by Matrix::parameters and
        // Parameters::solve, including inequalities that use an edited pivot.
        self.submit(Trial {
            base: base.clone(),
            rhs,
        })
    }

    fn submit(&self, trial: Trial) -> Result<LpSolution, ResolutionError> {
        check_cancelled().map_err(ResolutionError::Str)?;
        // Concurrent factories must not queue behind a slow solve. At most one
        // model is retained per session; dropping the runtime closes the channel.
        let Ok(mut worker) = self.worker.try_lock() else {
            return trial.cold();
        };
        let (reply, answer) = mpsc::channel();
        if worker.is_none() {
            let (tx, rx) = mpsc::channel::<Request>();
            #[cfg(test)]
            let hits = self.hits.clone();
            let started = std::thread::Builder::new()
                .name("highs-edits".into())
                .spawn(move || {
                    let mut cached = None;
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
                return trial.cold();
            }
            *worker = Some(tx);
        }
        if let Err(mpsc::SendError((trial, _, _))) =
            worker
                .as_ref()
                .unwrap()
                .send((trial, current_token(), reply))
        {
            *worker = None;
            return trial.cold();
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
    fn a_frozen_matrix_detaches_once_and_never_rebinds_to_a_foreign_trial() {
        let mut vars = ProblemVariables::new();
        let x = vars.add(variable().min(0));
        let base = Arc::new(
            PreparedLp::parse(x.into(), vec![(1. * x).eq(1.)], vars, LpSolver::Highs).unwrap(),
        );
        let run = |cached: &mut Option<Cached>, template: &Arc<PreparedLp>, rhs| {
            EditSession::run(
                cached,
                Trial {
                    base: template.clone(),
                    rhs: vec![(0, rhs)],
                },
                &Default::default(),
            )
            .unwrap()
        };
        let mut cache = None;
        assert_eq!(run(&mut cache, &base, 1.).cost, 1.);
        assert!(Arc::ptr_eq(&cache.as_ref().unwrap().current, &base));
        assert_eq!(run(&mut cache, &base, 3.).cost, 3.);
        let detached = &cache.as_ref().unwrap().current;
        assert!(!Arc::ptr_eq(detached, &base));
        let terms = detached.rows[0].terms.as_ptr();
        for rhs in [5., 1., 1e-12, 2.] {
            let solution = run(&mut cache, &base, rhs);
            assert_eq!(solution.value(x), rhs);
            assert_eq!(
                cache.as_ref().unwrap().current.rows[0].terms.as_ptr(),
                terms
            );
            assert_eq!(base.rows[0].rhs, 1.);
        }
        // An internal search can use the same Space for a different LP.
        // Scope IDs alone would incorrectly retain the previous coefficient.
        let mut other = base.as_ref().clone();
        other.rows[0].terms[0].1 = 2.;
        assert_eq!(run(&mut cache, &Arc::new(other), 2.).cost, 1.);
        assert_eq!(run(&mut cache, &base, 2.).cost, 2.);
    }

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
        let problem = || PreparedLp {
            solver: LpSolver::Highs,
            matrix: crate::matrix::Matrix {
                defs: vec![variable().min(0)],
                objective: vec![(0, 1.0)],
                rows: vec![super::super::ParsedRow {
                    terms: vec![(0, 1.0)],
                    is_equality: true,
                    rhs: 2.0,
                }],
                ..crate::matrix::Matrix::new()
            },
        };
        let token = CancellationToken::default();
        token.cancel();
        let cancelled = token.scope(|| session.solve(problem()));
        assert!(
            matches!(cancelled, Err(ResolutionError::Str(message)) if message.contains("cancelled"))
        );
        assert_eq!(session.solve(problem()).unwrap().cost, 2.0);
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
