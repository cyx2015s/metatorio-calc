//! Frozen columns can feed either direct optimization in solver units or a
//! study in declared game units. The same matrix handles canonical signs,
//! row ownership and the inverse projection of dual prices on both paths.

use super::{AIndexMap, AIndexSet, Error, IndexKey, LpSolver, Program, Row};
use crate::matrix::{Bounds, ColumnId, Matrix, RowId, Space};
use crate::study::Study;
use std::{borrow::Borrow, hash::Hash};

/// Original coordinates of a single [Program::into_study]. Extra variables for
/// soft limits have no activity key. A study point does not acquire the
/// frozen program's [super::Plan] identity.
pub struct StudyKeys<I, A> {
    rows: AIndexMap<I, Row>,
    keys: AIndexSet<A>,
    space: Space,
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
        let Self { rows, keys, space } = self;
        (
            rows.into_iter()
                .enumerate()
                .map(move |(i, (key, bound))| (key, bound, space.row(i))),
            keys.into_iter()
                .enumerate()
                .map(move |(i, key)| (key, space.column(i))),
        )
    }

    pub fn row<Q: ?Sized + Hash + Eq>(&self, key: &Q) -> Option<RowId>
    where
        I: Borrow<Q>,
    {
        self.rows.get_index_of(key).map(|i| self.space.row(i))
    }

    pub fn column<Q: ?Sized + Hash + Eq>(&self, key: &Q) -> Option<ColumnId>
    where
        A: Borrow<Q>,
    {
        self.keys.get_index_of(key).map(|i| self.space.column(i))
    }
}

impl<I: IndexKey, A: IndexKey> Program<I, A> {
    /// Study the full finite catalogue in its original units, with additional
    /// constraints, shadow prices, exclusive pairs or objective frontiers.
    /// Move the indexes and release the column-major catalogue before
    /// analysis. Delayed pricing does not materialize this full matrix.
    pub fn into_study(self, solver: LpSolver) -> Result<(Study, StudyKeys<I, A>), Error> {
        let matrix = self.matrix(false)?;
        let keys = StudyKeys {
            rows: self.rows,
            keys: self.keys,
            space: matrix.space,
        };
        drop((self.columns, self.reduced, self.costs, self.column_scale));
        Ok((Study::new(matrix, solver)?, keys))
    }

    pub(super) fn matrix(&self, conditioned: bool) -> Result<Matrix, Error> {
        let mut matrix = Matrix::new();
        matrix.defs.reserve_exact(self.keys.len());
        matrix
            .objective
            .reserve_exact(self.costs.iter().filter(|&&v| v != 0.).count());
        matrix.rows.reserve_exact(self.rows.len());
        matrix.images.reserve_exact(self.rows.len());
        let mut rows = vec![Vec::new(); self.rows.len()];
        let columns = if conditioned {
            self.solver_columns()
        } else {
            self.columns.basis(None)
        };
        for i in 0..self.keys.len() {
            if i.is_multiple_of(4096) {
                crate::control::check_cancelled().map_err(Error::Str)?;
            }
            let cost = if conditioned {
                self.internal_cost(i)
            } else {
                self.costs[i]
            };
            matrix.column(Bounds::NONNEGATIVE, cost)?;
            for (j, rate) in columns.terms(i) {
                let value = if conditioned {
                    self.row_scale[j] * rate * self.column_unit(i)
                } else {
                    rate
                };
                rows[j].push((i, value));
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
            matrix.push_row(row.bounds(), terms);
        }
        Ok(matrix)
    }
}
