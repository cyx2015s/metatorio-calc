//! The common two-phase loop for fixed and growing row sets. A restricted
//! optimum or a positive artificial objective only supplies prices. Both
//! need a completed pricing pass on this exact matrix before publication.

use super::{Coverage, Phase, Point, Prices, Repair, Restricted, check_cancelled};
use crate::Error;
use std::time::{Duration, Instant};

/// The evidence behind the prices of one pass. A repair has no usable
/// primal allocation in the original model.
pub enum Trial {
    Cost(Point),
    Feasibility(Repair),
}

impl Trial {
    pub fn prices(&self) -> Prices<'_> {
        match self {
            Self::Cost(point) => point.prices(),
            Self::Feasibility(repair) => repair.prices(),
        }
    }
}

/// Work since the previous pricing pass. A final zero-violation repair
/// belongs to the immediately following cost pass.
pub struct Progress {
    pub repaired: bool,
    pub solve_time: Duration,
}

/// Keep a failed or incomplete search distinct from a certified model status.
/// The caller can additionally distinguish domain and callback failures.
#[derive(Debug)]
pub enum DriveError {
    Solver(Phase, Error),
    Incomplete(&'static str),
}

impl From<DriveError> for Error {
    fn from(error: DriveError) -> Self {
        match error {
            DriveError::Incomplete(message) => Error::Other(message),
            DriveError::Solver(_, error) => error,
        }
    }
}

// One zero artificial objective warrants one confirmation on the same
// columns. Never cycle or publish a contradictory infeasibility certificate.
fn confirm(result: Result<Point, Error>) -> Result<Trial, DriveError> {
    match result {
        Ok(point) => Ok(Trial::Cost(point)),
        Err(Error::Infeasible) => Err(DriveError::Incomplete(
            "inconsistent feasibility results on restricted LP",
        )),
        Err(e) => Err(DriveError::Solver(Phase::Cost, e)),
    }
}

fn trial(
    problem: &mut Restricted,
    repair_first: bool,
    exhausted: bool,
) -> Result<(Trial, bool), DriveError> {
    if !repair_first || exhausted {
        match problem.solve_phase2() {
            Ok(point) => return Ok((Trial::Cost(point), false)),
            Err(Error::Infeasible) if !exhausted => (),
            Err(e) => return Err(DriveError::Solver(Phase::Cost, e)),
        }
    }
    let repair = problem
        .solve_phase1()
        .map_err(|e| DriveError::Solver(Phase::Feasibility, e))?;
    if repair.violation > 0. {
        Ok((Trial::Feasibility(repair), true))
    } else if repair.violation == 0. {
        drop(repair);
        confirm(problem.solve_phase2()).map(|point| (point, true))
    } else {
        Err(DriveError::Incomplete("invalid artificial objective"))
    }
}

/// Price a restricted model until all omitted directions are covered.
/// `project` reads the model and can release the dense point before pricing.
/// The `price` callback sees this projection read-only. It may append optional
/// columns and rows that admit zero on all previous columns, never change the
/// problem being priced. `exhausted` means no omitted variables remain.
///
/// After admitting repair columns, fixed-row searches can probe the cost
/// basis directly. Large dynamic models may stay in feasibility until all
/// artificial violations vanish, saving repeated infeasible solves.
pub fn price_until_complete<M, T, E: From<DriveError>>(
    model: &mut M,
    problem: fn(&mut M) -> &mut Restricted,
    mut exhausted: bool,
    after_repair: Phase,
    mut project: impl FnMut(&M, Trial) -> Result<T, Error>,
    mut price: impl FnMut(&mut M, &T, Progress) -> Result<Coverage, E>,
) -> Result<T, E> {
    let mut repair_first = false;
    loop {
        let start = Instant::now();
        let lp = problem(model);
        let (probe, repaired) = trial(lp, repair_first, exhausted)?;
        let phase = probe.prices().phase();
        let (rows, columns) = (lp.num_rows(), lp.num_cols());
        let identity = (lp.space, lp.offset, lp.refined, lp.tight_tolerances);
        let view = project(model, probe).map_err(|e| DriveError::Solver(phase, e))?;
        check_cancelled().map_err(|e| DriveError::Solver(phase, e))?;
        if exhausted {
            return Ok(view);
        }
        let progress = Progress {
            repaired,
            solve_time: start.elapsed(),
        };
        let coverage = price(model, &view, progress)?;
        check_cancelled().map_err(|e| DriveError::Solver(phase, e))?;
        let lp = problem(model);
        if identity != (lp.space, lp.offset, lp.refined, lp.tight_tolerances)
            || lp.num_cols() < columns
            || lp.num_rows() < rows
        {
            return Err(DriveError::Incomplete("pricing changed the restricted model").into());
        }
        // The usual nonnegative columns have no stored bounds. Check only
        // newly explicit bounds and newly discovered rows, never old terms.
        if lp
            .column_bounds
            .get(columns..)
            .unwrap_or_default()
            .iter()
            .any(|b| b.lower != 0.)
            || lp.rows[rows..].iter().any(|r| !r.bounds.contains(0.))
        {
            return Err(DriveError::Incomplete("pricing introduced a mandatory direction").into());
        }
        if lp.num_cols() != columns {
            exhausted = coverage == Coverage::Exhausted;
            repair_first = phase == Phase::Feasibility && after_repair == Phase::Feasibility;
            continue;
        }
        if lp.num_rows() != rows || coverage == Coverage::Pending {
            return Err(DriveError::Incomplete(
                "pricing incomplete: no progress on uncertified families",
            )
            .into());
        }
        return Ok(view);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::matrix::Bounds;

    #[test]
    fn pricing_cannot_publish_a_point_for_a_different_objective() {
        let mut lp = Restricted::new();
        let result = price_until_complete(
            &mut lp,
            |p| p,
            false,
            Phase::Cost,
            |_, trial| Ok(trial),
            |p, _, _| -> Result<Coverage, Error> {
                p.set_offset(7.)?;
                Ok(Coverage::NoImprovement)
            },
        );
        assert!(matches!(
            result,
            Err(Error::Other("pricing changed the restricted model"))
        ));
        assert_eq!(lp.solve_phase2().unwrap().cost, 7.);
    }

    #[test]
    fn recovery_cannot_cycle_on_an_unchanged_restricted_master() {
        let mut problem = Restricted::new();
        let demand = problem.add_row(Bounds::fixed(1.)).unwrap();
        assert!(matches!(
            trial(&mut problem, false, false),
            Ok((Trial::Feasibility(_), true))
        ));
        problem
            .add_column(Bounds::NONNEGATIVE, 1., [(demand, 1.)])
            .unwrap();
        assert!(matches!(
            trial(&mut problem, true, false),
            Ok((Trial::Cost(_), true))
        ));
        assert!(matches!(
            confirm(Err(Error::Infeasible)),
            Err(DriveError::Incomplete(_))
        ));
    }
}
