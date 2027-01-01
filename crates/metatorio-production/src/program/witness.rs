//! Check a restricted optimum against either a frozen activity catalog
//! or the submitted columns of a game's on-demand model.

use super::{AIndexMap, Error, IndexKey, LpSolver, Plan, PlanValues, Primal, Program, Row, Sum};
use metatorio_solver::master::Generated;
use metatorio_solver::matrix::{ColumnId, RowId};
use metatorio_tasks::check_cancelled;

/// Replay a generation run expressed in native units with nonnegative
/// activities. The game is responsible for the pricing certificate and for
/// declaring the original rows and columns. This verifies the primal only.
/// Without a frozen catalog, the result cannot claim ownership by a [Program].
pub struct Replay<'a, A> {
    run: &'a Generated,
    primal: Primal<A>,
    seen: Vec<bool>,
    scratch: AIndexMap<usize, Sum>,
}

impl<'a, A: IndexKey> Replay<'a, A> {
    pub fn new(run: &'a Generated) -> Self {
        Self {
            run,
            primal: Primal::new(run.point.prices().as_slice().len()),
            seen: vec![false; run.point.primal().len()],
            scratch: AIndexMap::default(),
        }
    }

    /// Visit every submitted column once. Only positive amounts need a
    /// native key, cost and terms. Repeated terms are merged before scaling.
    pub fn activity<T: IntoIterator<Item = (RowId, f64)>>(
        &mut self,
        column: ColumnId,
        declare: impl FnOnce() -> (A, f64, T),
    ) -> Result<(), Error> {
        if column.index().is_multiple_of(4096) {
            check_cancelled().map_err(Error::Str)?;
        }
        let x = generated_amount(self.run, column, &self.seen)?;
        if self.primal.active(x)? {
            let (key, cost, terms) = declare();
            if self.primal.amounts.contains_key(&key) {
                return Err(Error::Other("repeated generated activity or column"));
            }
            self.run.point.accumulate(&mut self.scratch, terms)?;
            self.primal.add(
                key,
                x,
                cost,
                self.scratch.iter().map(|(&i, a)| (i, a.value())),
            );
        }
        self.seen[column.index()] = true;
        Ok(())
    }

    /// Bind all rows to their native keys and bounds in any order.
    pub fn finish<I: IndexKey>(
        self,
        rows: impl IntoIterator<Item = (I, RowId, Row)>,
    ) -> Result<PlanValues<I, A>, Error> {
        check_cancelled().map_err(Error::Str)?;
        if self.seen.contains(&false) {
            return Err(Error::Other("incomplete generated activity mapping"));
        }
        let prices = self.run.point.prices();
        let mut seen = vec![false; prices.as_slice().len()];
        let rows = rows.into_iter().map(|(key, row, bound)| {
            prices.get(row)?;
            if !bound.rhs().is_finite() || std::mem::replace(&mut seen[row.index()], true) {
                return Err(Error::Other("invalid or repeated generated row"));
            }
            Ok((row.index(), key, bound))
        });
        self.primal.finish(
            rows,
            self.run.point.cost,
            LpSolver::Highs,
            true,
            self.seen.len(),
            self.run.pricing_passes,
        )
    }
}

fn generated_amount(run: &Generated, column: ColumnId, seen: &[bool]) -> Result<f64, Error> {
    let x = run.point.value(column)?;
    if seen[column.index()] {
        return Err(Error::Other("repeated generated activity or column"));
    }
    if x < -1e-7 {
        return Err(Error::Other("negative activity amount"));
    }
    Ok(x)
}

impl<I: IndexKey, A: IndexKey> Program<I, A> {
    /// Accept a game-specific generation run in the original row and column
    /// units. Supply each native row once and each submitted column once.
    /// Omitted activities have value zero, but *all* reduced costs are checked.
    /// A different restricted formulation, an incomplete price search or a
    /// stale key mapping cannot by itself establish a catalog optimum.
    pub fn verify_generated(
        &self,
        run: &Generated,
        rows: impl IntoIterator<Item = (I, RowId)>,
        columns: impl IntoIterator<Item = (A, ColumnId)>,
    ) -> Result<Plan<I, A>, Error> {
        check_cancelled().map_err(Error::Str)?;
        let point = &run.point;
        let prices = point.prices();
        if self.rows.len() != prices.as_slice().len() {
            return Err(Error::Other("generated LP has a different number of rows"));
        }
        let mut dual = vec![f64::NAN; self.rows.len()];
        let mut seen = vec![false; dual.len()];
        for (key, row) in rows {
            let price = prices.get(row)?;
            let i = self
                .rows
                .get_index_of(&key)
                .ok_or(Error::Other("unknown generated row"))?;
            if !price.is_finite()
                || !dual[i].is_nan()
                || std::mem::replace(&mut seen[row.index()], true)
            {
                return Err(Error::Other("invalid or repeated generated row"));
            }
            dual[i] = price;
        }
        let submitted = point.primal().len();
        if submitted > self.keys.len() {
            return Err(Error::Other("more columns than declared activities"));
        }
        let mut mapped = vec![false; self.keys.len()];
        let mut seen = vec![false; submitted];
        let values = columns.into_iter().map(|(key, column)| {
            let x = generated_amount(run, column, &seen)?;
            let i = self
                .keys
                .get_index_of(&key)
                .ok_or(Error::Other("unknown generated activity"))?;
            if std::mem::replace(&mut mapped[i], true) {
                return Err(Error::Other("repeated generated activity or column"));
            }
            seen[column.index()] = true;
            Ok((i, x))
        });
        let plan = self.verify_primal(
            point.cost,
            values,
            submitted,
            run.pricing_passes,
            LpSolver::Highs,
            true,
        )?;
        if seen.contains(&false) {
            return Err(Error::Other("incomplete generated activity mapping"));
        }
        // These prices refer to the game rows, not the optional near-parallel
        // row reduction that the built-in finite solver may have selected.
        self.verify_dual(&dual, plan.cost, None)?;
        Ok(plan)
    }
}
