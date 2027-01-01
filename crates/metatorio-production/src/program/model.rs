//! Frozen columns can feed either direct optimization in solver units or a
//! study in declared game units. The same matrix handles canonical signs,
//! row ownership and the inverse projection of dual prices on both paths.

use super::{AIndexMap, AIndexSet, Error, IndexKey, LpSolver, Program, Row};
use metatorio_solver::matrix::{Bounds, ColumnId, ColumnRange, Matrix, RowId, SparseRow};
use metatorio_solver::study::Study;
use std::{borrow::Borrow, hash::Hash};

/// Original coordinates of a single [Program::into_study]. Extra variables for
/// soft limits have no activity key. A study point does not acquire the
/// frozen program's [super::Plan] identity.
pub struct StudyKeys<I, A> {
    rows: AIndexMap<I, Row>,
    keys: AIndexSet<A>,
    row_ids: Vec<RowId>,
    columns: ColumnRange,
}

impl<I: IndexKey, A: IndexKey> StudyKeys<I, A> {
    /// Move the original keys into a report without building a reverse map.
    /// The handles do not include artificial columns or extra study limits.
    pub fn into_bindings(
        self,
    ) -> (
        impl ExactSizeIterator<Item = (I, Row, RowId)>,
        impl ExactSizeIterator<Item = (A, ColumnId)>,
    ) {
        let Self {
            rows,
            keys,
            row_ids,
            columns,
        } = self;
        (
            rows.into_iter()
                .zip(row_ids)
                .map(|((key, bound), id)| (key, bound, id)),
            keys.into_iter().zip(columns.iter()),
        )
    }

    pub fn row<Q: ?Sized + Hash + Eq>(&self, key: &Q) -> Option<RowId>
    where
        I: Borrow<Q>,
    {
        self.rows.get_index_of(key).map(|i| self.row_ids[i])
    }

    pub fn column<Q: ?Sized + Hash + Eq>(&self, key: &Q) -> Option<ColumnId>
    where
        A: Borrow<Q>,
    {
        self.keys
            .get_index_of(key)
            .and_then(|i| self.columns.get(i))
    }
}

impl<I: IndexKey, A: IndexKey> Program<I, A> {
    /// Study the full finite catalogue in its original units, with additional
    /// constraints, shadow prices, exclusive pairs or objective frontiers.
    /// Move the indexes and release the column-major catalogue before
    /// analysis. Delayed pricing does not materialize this full matrix.
    pub fn into_study(self, solver: LpSolver) -> Result<(Study, StudyKeys<I, A>), Error> {
        let mut row_ids = Vec::with_capacity(self.rows.len());
        let matrix = self.matrix(false, |id| row_ids.push(id))?;
        let keys = StudyKeys {
            rows: self.rows,
            keys: self.keys,
            row_ids,
            columns: matrix.column_range(0..matrix.num_columns())?,
        };
        drop((self.columns, self.reduced, self.costs, self.column_scale));
        Ok((Study::new(matrix, solver)?, keys))
    }

    pub(super) fn matrix(
        &self,
        conditioned: bool,
        mut bind: impl FnMut(RowId),
    ) -> Result<Matrix, Error> {
        let mut matrix = Matrix::with_capacity(self.rows.len(), self.keys.len());
        let mut rows: Vec<SparseRow> = (0..self.rows.len()).map(|_| matrix.sparse_row()).collect();
        let columns = if conditioned {
            self.solver_columns()
        } else {
            self.columns.basis(None)
        };
        for i in 0..self.keys.len() {
            if i.is_multiple_of(4096) {
                metatorio_tasks::check_cancelled().map_err(Error::Str)?;
            }
            let cost = if conditioned {
                self.internal_cost(i)
            } else {
                self.costs[i]
            };
            let column = matrix.column(Bounds::NONNEGATIVE, cost)?;
            for (j, rate) in columns.terms(i) {
                let value = if conditioned {
                    self.row_scale[j] * rate * self.column_unit(i)
                } else {
                    rate
                };
                rows[j].add(column, value)?;
            }
        }
        // One coefficient per key was guaranteed by Builder. A column scan
        // emits sorted rows, so there is no second sparse merge or sort.
        for (j, terms) in rows.into_iter().enumerate() {
            let row = if conditioned {
                self.solver_row(j).with_rhs(self.rhs(j))
            } else {
                self.rows[j]
            };
            bind(matrix.submit(row.bounds(), terms)?);
        }
        Ok(matrix)
    }
}
