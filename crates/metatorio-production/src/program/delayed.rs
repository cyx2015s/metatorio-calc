//! Fixed native rows and a finite domain of unexpanded alternatives.
//! Only seed and admitted activities survive a pricing pass.
use super::round::require_improvement;
use super::table::net_terms;
use super::{
    AIndexMap, ActivityTable, Error, GenerationLimits, IndexKey, LpSolver, Plan, PlanValues,
    PriceRound, Primal, Program,
};
use metatorio_solver::master::{Coverage, Generated, Generation, Restricted};
use metatorio_solver::matrix::{Bounds, ColumnId, RowId};
use metatorio_tasks::check_cancelled;
use std::cell::RefCell;

/// A completed restricted solve, bound to the actual submitted activities.
/// Consume directly, or require a certificate against an independent catalog.
#[derive(Debug)]
pub struct Admitted<I, A> {
    table: ActivityTable<I, A>,
    result: Generated,
    rows: Vec<RowId>,
    columns: Vec<ColumnId>,
}

impl<I: IndexKey, A: IndexKey> Admitted<I, A> {
    /// Check the original equations and cost without re-expanding any
    /// candidate, including candidates with zero activity in the optimum.
    pub fn into_values(self) -> Result<PlanValues<I, A>, Error> {
        let Self {
            table,
            result,
            columns,
            ..
        } = self;
        let values = columns.into_iter().enumerate().map(|(i, col)| {
            let value = result.point.value(col)?;
            if value < -1e-7 {
                return Err(Error::Other("negative activity amount"));
            }
            Ok((i, value))
        });
        let primal = Primal::read(
            table.rows.len(),
            &table.keys,
            &table.costs,
            &table.columns,
            values,
        )?;
        primal.finish(
            &table.rows,
            result.point.cost,
            LpSolver::Highs,
            true,
            table.len(),
            result.pricing_passes,
        )
    }

    /// Also verify the dual against every activity in the reviewed program,
    /// including alternatives omitted by a game's candidate generator.
    pub fn verify(self, program: &Program<I, A>) -> Result<Plan<I, A>, Error> {
        program.verify_generated(
            &self.result,
            self.table.rows.into_keys().zip(self.rows),
            self.table.keys.into_iter().zip(self.columns),
        )
    }
}

impl<I: IndexKey, A: IndexKey> ActivityTable<I, A> {
    /// Start with this table's declared rows and seed columns. Domain members
    /// may borrow native records. Expansion must be deterministic and each
    /// member must have a distinct activity key. Search chooses positions only.
    ///
    /// Rows and costs must already be representable in the native LP. If
    /// their scaling depends on the complete catalog, freeze it with
    /// [Self::finish] and use [Program::solve_generated_by] instead.
    pub fn generate_by<K, T>(
        mut self,
        domain: &[K],
        limits: GenerationLimits,
        expand: impl Fn(&K) -> (A, f64, T),
        mut search: impl FnMut(&PriceRound<'_, I, K>) -> Result<Vec<usize>, Error>,
    ) -> Result<Admitted<I, A>, Error>
    where
        T: IntoIterator<Item = (I, f64)>,
    {
        check_cancelled().map_err(Error::Str)?;
        let mut lp = Restricted::new();
        let rows = self
            .rows
            .values()
            .map(|bound| lp.add_row(bound.bounds()))
            .collect::<Result<Vec<_>, _>>()?;
        let terms = |&(i, v): &(usize, f64)| (rows[i], v);
        let mut columns = Vec::with_capacity(self.len());
        for activity in self.iter() {
            columns.push(lp.add_column(
                Bounds::NONNEGATIVE,
                activity.cost,
                activity.indexed_terms().iter().map(terms),
            )?);
        }
        let seeds = self.len();
        let scratch = RefCell::new(AIndexMap::default());
        let mut session = Generation::new(lp);
        if !domain.is_empty() {
            session.register(|prices, offers| {
                let phase = prices.phase();
                let dual = prices.as_slice();
                let quote = |i| {
                    check_cancelled().map_err(Error::Str)?;
                    let (key, cost, rates) = expand(&domain[i]);
                    let mut sums = scratch.borrow_mut();
                    let net = net_terms(&self.rows, &mut sums, &key, rates).map_err(Error::Str)?;
                    phase.reduced_cost(cost, net, dual)
                };
                let round = PriceRound {
                    phase,
                    limit: offers.remaining().min(domain.len()),
                    len: domain.len(),
                    rows: &self.rows,
                    prices: dual,
                    available: &|i| (!offers.contains(i)).then(|| &domain[i]),
                    quote: &quote,
                };
                let selected = round.select(&mut search)?;
                if selected.is_empty() {
                    return Ok(Coverage::NoImprovement);
                }
                for i in selected {
                    let (key, cost, rates) = expand(&domain[i]);
                    self.activity(key, cost, rates).map_err(Error::Str)?;
                    let column = self.columns.terms(self.len() - 1);
                    require_improvement(phase.reduced_cost(cost, column.iter().copied(), dual)?)?;
                    columns.push(offers.add(
                        i,
                        Bounds::NONNEGATIVE,
                        cost,
                        column.iter().map(terms),
                    )?);
                }
                Ok(if self.len() - seeds == domain.len() {
                    Coverage::Exhausted
                } else {
                    Coverage::Pending
                })
            });
        }
        let result = session.solve_with(limits)?;
        Ok(Admitted {
            table: self,
            result,
            rows,
            columns,
        })
    }
}
