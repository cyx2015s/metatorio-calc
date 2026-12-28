//! A batched pricing extension point for open catalogs. A family can price
//! algebraically, enumerate implicitly, or scan a precompiled finite table.
//! The driver owns the master and never calls user code per candidate.

use super::{Point, Prices, Restricted, check_cancelled};
use crate::Error;
use crate::matrix::{Bounds, ColumnId, RowId, Space};
use indexmap::IndexMap;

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

/// Implements one independent family of optional columns on fixed rows.
/// A family owns the mapping from stable, local keys to game-specific data.
/// All terms and costs use exactly the units declared on the restricted LP.
///
/// Providers may submit extra support columns of either sign of reduced cost.
/// Omitted variables must have lower bound zero. Mandatory, signed or fixed
/// variables belong in the initial restricted problem. Returning
/// [`Coverage::NoImprovement`] requires checking all omitted directions or
/// proving an equivalent bound. A heuristic alone must return
/// [`Coverage::Pending`] unless followed by a complete pricing step.
pub trait Pricing {
    fn price(&mut self, prices: Prices<'_>, offers: &mut Offers<'_>) -> Result<Coverage, Error>;
}

impl<P: Pricing + ?Sized> Pricing for &mut P {
    fn price(&mut self, prices: Prices<'_>, offers: &mut Offers<'_>) -> Result<Coverage, Error> {
        (**self).price(prices, offers)
    }
}

type Members = IndexMap<usize, usize, ahash::RandomState>;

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
    oracle: Box<dyn Pricing + 'a>,
    members: Members,
    exhausted: bool,
}

/// A pricing session consumes a restricted LP. Providers can borrow a
/// catalog for the duration of a single solve.
///
/// ```
/// use metatorio_solver::{Error, matrix::{Bounds, RowId}};
/// use metatorio_solver::master::{Coverage, Generation, Offers, Prices, Pricing, Restricted};
///
/// // A third-party cutting pattern generator. Only the maximal yield of
/// // this single-size cut is needed for positive demand at positive cost.
/// struct Cuts { rolls: RowId, width: usize, piece: usize }
/// impl Pricing for Cuts {
///     fn price(&mut self, prices: Prices<'_>, offers: &mut Offers<'_>) -> Result<Coverage, Error> {
///         let n = self.width / self.piece;
///         let pattern = [(self.rolls, n as f64)];
///         if !offers.contains(n) && prices.reduced_cost(2., pattern)? < 0. {
///             offers.add(n, Bounds::NONNEGATIVE, 2., pattern)?;
///             Ok(Coverage::Pending)
///         } else {
///             Ok(Coverage::NoImprovement)
///         }
///     }
/// }
/// # fn run() -> Result<(), Error> {
/// let mut lp = Restricted::new();
/// let pieces = lp.add_row(Bounds::at_least(12.))?;
/// let mut session = Generation::new(lp);
/// let patterns = session.register(Cuts { rolls: pieces, width: 9, piece: 2 });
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

    pub fn register(&mut self, provider: impl Pricing + 'a) -> FamilyId {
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
        loop {
            check_cancelled()?;
            let state = self.problem.solve_phase2();
            let repair;
            let complete = self.families.iter().all(|f| f.exhausted);
            let prices = match &state {
                Ok(point) => point.prices(),
                Err(Error::Infeasible) if !complete => {
                    repair = self.problem.solve_phase1()?;
                    if repair.violation <= 0. {
                        return Err(Error::Other(
                            "inconsistent feasibility results on restricted LP",
                        ));
                    }
                    repair.prices()
                }
                // With every omitted variable zero an unbounded ray is
                // also an unbounded ray of the full problem.
                Err(_) => return Err(state.unwrap_err()),
            };
            if !complete {
                if passes == limits.max_passes {
                    return Err(Error::Str(format!(
                        "pricing incomplete after {passes} passes"
                    )));
                }
                passes += 1;
                let before = self.problem.num_cols();
                let mut pending = false;
                for family in self.families.iter_mut().filter(|f| !f.exhausted) {
                    check_cancelled()?;
                    let mut offers = Offers {
                        problem: &mut self.problem,
                        members: &mut family.members,
                        remaining: limits.batch_size,
                        rejected: None,
                    };
                    let result = family.oracle.price(prices, &mut offers);
                    check_cancelled()?;
                    if let Some(err) = offers.rejected {
                        return Err(err);
                    }
                    match result {
                        Ok(Coverage::Pending) => pending = true,
                        Ok(Coverage::Exhausted) => family.exhausted = true,
                        Ok(Coverage::NoImprovement) => (),
                        // Provider failures aren't certificates about this LP.
                        Err(e @ (Error::Infeasible | Error::Unbounded)) => {
                            return Err(Error::Str(format!("pricing provider failed: {e}")));
                        }
                        Err(e) => return Err(e),
                    }
                }
                if self.problem.num_cols() != before {
                    continue;
                }
                if pending {
                    return Err(Error::Other(
                        "pricing incomplete: no progress on uncertified families",
                    ));
                }
            }
            check_cancelled()?;
            return Ok(Generated {
                point: state?,
                pricing_passes: passes,
                space: self.problem.space,
                families: self.families.into_iter().map(|f| f.members).collect(),
            });
        }
    }
}
