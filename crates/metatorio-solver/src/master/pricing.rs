//! A batched pricing extension point for open catalogs. A family can price
//! algebraically, enumerate implicitly, or scan a precompiled finite table.
//! The driver owns the master and never calls user code per candidate.

use super::{Phase, Point, Prices, Restricted, Trial, check_cancelled, price_until_complete};
use crate::Error;
use crate::matrix::{Bounds, ColumnId, RowId, Space};

/// Limits apply to pricing calls, not to solver pivots. A pass visits each
/// non-exhausted family once. The batch limit is per family, including any
/// companion columns. A restricted optimum alone is never a certificate.
#[derive(Clone, Copy, Debug)]
pub struct GenerationLimits {
    pub max_passes: usize,
    pub batch_size: usize,
}

impl Default for GenerationLimits {
    fn default() -> Self {
        Self {
            max_passes: 256,
            batch_size: 256,
        }
    }
}

/// The explicit completeness contract of one pricing call. The mathematical
/// validity of a certificate depends on the provider covering its own domain.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Coverage {
    /// Search is unfinished. Without new columns from at least one provider
    /// this yields an incomplete-search error, never a successful solve.
    Pending,
    /// No omitted variable can improve the objective at *these* prices.
    /// A change of phase or a new basis must ask this family again.
    NoImprovement,
    /// Every variable of the family has been submitted. Permanent.
    Exhausted,
}

impl Coverage {
    /// All domains must certify the same dual solution. An unfinished
    /// domain keeps the search open even if other domains are exhausted.
    pub fn combine(self, other: Self) -> Self {
        use Coverage::*;
        match (self, other) {
            (Pending, _) | (_, Pending) => Pending,
            (Exhausted, Exhausted) => Exhausted,
            _ => NoImprovement,
        }
    }
}
type Oracle<'a> = dyn FnMut(Prices<'_>, &mut Offers<'_>) -> Result<Coverage, Error> + 'a;
type Members = crate::AIndexMap<usize, usize>;

/// A family can submit only its own optional columns. Invalid submissions
/// fail the pass even if a provider forgets to propagate an error.
pub struct Offers<'a> {
    problem: &'a mut Restricted,
    members: &'a mut Members,
    remaining: usize,
    rejected: Option<Error>,
}

impl Offers<'_> {
    pub fn remaining(&self) -> usize {
        self.remaining
    }

    pub fn contains(&self, key: usize) -> bool {
        self.members.contains_key(&key)
    }

    pub fn add(
        &mut self,
        key: usize,
        bounds: Bounds,
        cost: f64,
        terms: impl IntoIterator<Item = (RowId, f64)>,
    ) -> Result<ColumnId, Error> {
        if let Some(reason) = &self.rejected {
            return Err(reason.clone());
        }
        let result = if self.remaining == 0 {
            Err(Error::Other("pricing batch limit exceeded"))
        } else if self.contains(key) {
            Err(Error::Str(format!(
                "duplicate pricing key {key} in the same family"
            )))
        } else if bounds.lower != 0. || !bounds.contains(0.) {
            Err(Error::Other(
                "delayed variables must have bounds [0, upper]",
            ))
        } else {
            self.problem.add_column(bounds, cost, terms)
        };
        match result {
            Ok(id) => {
                self.members.insert(key, id.index());
                self.remaining -= 1;
                Ok(id)
            }
            Err(e) => {
                self.rejected = Some(e.clone());
                Err(e)
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct FamilyId(Space, usize);

/// An optimum of the registered problem, conditional on provider coverage.
/// Only accepted keys take space. An omitted variable has value zero.
#[derive(Debug)]
pub struct Generated {
    pub point: Point,
    pub pricing_passes: usize,
    space: Space,
    families: Vec<Members>,
}

impl Generated {
    /// Accepted columns in submission order, including any inactive ones.
    pub fn columns(
        &self,
        id: FamilyId,
    ) -> Result<impl ExactSizeIterator<Item = (usize, ColumnId)> + '_, Error> {
        if id.0 != self.space || self.point.space != self.space {
            return Err(Error::Other("pricing family from a different LP"));
        }
        Ok(self.families[id.1]
            .iter()
            .map(move |(&key, &index)| (key, id.0.column(index))))
    }
}

struct Family<'a> {
    oracle: Box<Oracle<'a>>,
    members: Members,
    exhausted: bool,
}

/// A pricing session consumes a restricted LP. Providers can borrow a
/// catalog for the duration of a single solve.
///
/// ```
/// use metatorio_solver::{Error, matrix::Bounds, master::{Coverage, Generation, Restricted}};
/// # fn run() -> Result<(), Error> {
/// let mut lp = Restricted::new();
/// let pieces = lp.add_row(Bounds::at_least(12.))?;
/// let mut session = Generation::new(lp);
/// // A single cut size. Only the largest yield per roll is needed.
/// let (width, piece) = (9, 2);
/// let patterns = session.register(|prices, offers| {
///     let n = width / piece;
///     let pattern = [(pieces, n as f64)];
///     if prices.reduced_cost(2., pattern)? < 0. {
///         offers.add(n, Bounds::NONNEGATIVE, 2., pattern)?;
///         Ok(Coverage::Exhausted)
///     } else {
///         Ok(Coverage::NoImprovement)
///     }
/// });
/// let solution = session.solve()?;
/// assert_eq!(solution.point.cost, 6.);
/// let (pieces_per_roll, variable) = solution.columns(patterns)?.next().unwrap();
/// assert_eq!((pieces_per_roll, solution.point.value(variable)?), (4, 3.));
/// # Ok(()) }
/// # run().unwrap();
/// ```
pub struct Generation<'a> {
    problem: Restricted,
    families: Vec<Family<'a>>,
}

impl<'a> Generation<'a> {
    pub fn new(problem: Restricted) -> Self {
        Self {
            problem,
            families: Vec::new(),
        }
    }

    /// Register one independent family of optional columns on fixed rows.
    /// A family owns the mapping from stable, local keys to game-specific data.
    /// All terms and costs use exactly the units declared on the restricted LP.
    ///
    /// Providers may submit extra support columns of either sign of reduced cost.
    /// Omitted variables must have lower bound zero. Mandatory, signed or fixed
    /// variables belong in the initial restricted problem. Returning
    /// [`Coverage::NoImprovement`] requires checking all omitted directions or
    /// proving an equivalent bound. A heuristic alone must return
    /// [`Coverage::Pending`] unless followed by a complete pricing step.
    pub fn register(
        &mut self,
        provider: impl FnMut(Prices<'_>, &mut Offers<'_>) -> Result<Coverage, Error> + 'a,
    ) -> FamilyId {
        let id = FamilyId(self.problem.space, self.families.len());
        self.families.push(Family {
            oracle: Box::new(provider),
            members: Members::default(),
            exhausted: false,
        });
        id
    }

    pub fn solve(self) -> Result<Generated, Error> {
        self.solve_with(GenerationLimits::default())
    }

    pub fn solve_with(mut self, limits: GenerationLimits) -> Result<Generated, Error> {
        if limits.batch_size == 0 {
            return Err(Error::Other("pricing batch size must be positive"));
        }
        let mut passes = 0;
        let exhausted = self.families.is_empty();
        let result = price_until_complete(
            &mut self,
            |session| &mut session.problem,
            exhausted,
            Phase::Cost,
            |_, trial| Ok(trial),
            |session, trial, _| {
                if passes == limits.max_passes {
                    return Err(Error::IncompletePricing { passes });
                }
                passes += 1;
                let mut coverage = Coverage::Exhausted;
                for family in session.families.iter_mut().filter(|f| !f.exhausted) {
                    check_cancelled()?;
                    let mut offers = Offers {
                        problem: &mut session.problem,
                        members: &mut family.members,
                        remaining: limits.batch_size,
                        rejected: None,
                    };
                    let result = (family.oracle)(trial.prices(), &mut offers);
                    check_cancelled()?;
                    if let Some(err) = offers.rejected {
                        return Err(err);
                    }
                    match result {
                        Ok(status) => {
                            family.exhausted = status == Coverage::Exhausted;
                            coverage = coverage.combine(status);
                        }
                        // Provider failures aren't certificates about this LP.
                        Err(e @ (Error::Infeasible | Error::Unbounded)) => {
                            return Err(Error::Str(format!("pricing provider failed: {e}")));
                        }
                        Err(e) => return Err(e),
                    }
                }
                Ok(coverage)
            },
        )?;
        let Trial::Cost(point) = result else {
            return Err(Error::Infeasible);
        };
        Ok(Generated {
            point,
            pricing_passes: passes,
            space: self.problem.space,
            families: self.families.into_iter().map(|f| f.members).collect(),
        })
    }
}
