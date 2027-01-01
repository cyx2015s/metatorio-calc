//! Verify a foreign restricted solve against a reviewed, frozen program.
use super::{Error, IndexKey, LpSolver, Plan, Program};
use metatorio_solver::master::Generated;
use metatorio_solver::matrix::{ColumnId, RowId};
use metatorio_tasks::check_cancelled;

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
