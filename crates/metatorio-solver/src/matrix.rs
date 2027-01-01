//! Continuous minimization in original units.
//!
//! Matrix coordinates are scoped to one construction. They are never persistent
//! game or document identifiers. Only the small handles carry an owner token;
//! compressed terms and native backends see ordinary contiguous indices.

use crate::lp_model::ResolutionError as Error;
pub mod parallel;

/// Bounds apply to the weighted sum of the declared coefficients in this row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Row {
    Equal(f64),
    AtLeast(f64),
    AtMost(f64),
}

/// Artificial-variable minimisation assigns *zero* cost to all real columns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Feasibility,
    Cost,
}

impl Phase {
    /// Quote one canonical sparse column. Terms must be net coefficients,
    /// in the same row coordinates and units as the supplied dual prices.
    /// Feasibility restoration assigns zero objective to real activities.
    #[inline]
    pub fn reduced_cost(
        self,
        cost: f64,
        terms: impl IntoIterator<Item = (usize, f64)>,
        prices: &[f64],
    ) -> Result<f64, Error> {
        if !cost.is_finite() {
            return Err(Error::Other("non-finite column cost"));
        }
        let mut sum = Sum::default();
        if self == Self::Cost {
            sum.add(cost);
        }
        for (row, a) in terms {
            let price = prices.get(row).ok_or(Error::Other("unknown price row"))?;
            sum.add(-a * price);
        }
        let rc = sum.value();
        if !rc.is_finite() {
            return Err(Error::Other("non-finite reduced cost"));
        }
        Ok(rc)
    }
}

impl Row {
    /// The declared right-hand side in native units.
    pub fn rhs(self) -> f64 {
        match self {
            Self::Equal(v) | Self::AtLeast(v) | Self::AtMost(v) => v,
        }
    }

    /// The same restriction for a matrix or a restricted master.
    pub fn bounds(self) -> Bounds {
        match self {
            Self::Equal(v) => Bounds::fixed(v),
            Self::AtLeast(v) => Bounds::at_least(v),
            Self::AtMost(v) => Bounds::at_most(v),
        }
    }

    pub fn with_rhs(self, rhs: f64) -> Self {
        match self {
            Self::Equal(_) => Self::Equal(rhs),
            Self::AtLeast(_) => Self::AtLeast(rhs),
            Self::AtMost(_) => Self::AtMost(rhs),
        }
    }

    /// Distance from a finite total to the permitted interval, in native units.
    pub fn violation(self, actual: f64) -> f64 {
        match self {
            Self::Equal(v) => (actual - v).abs(),
            Self::AtLeast(v) => (v - actual).max(0.),
            Self::AtMost(v) => (actual - v).max(0.),
        }
    }

    pub fn accepts(self, total: f64, volume: f64) -> bool {
        total.is_finite()
            && volume.is_finite()
            && self.violation(total) <= crate::numerics::row_tolerance(self.rhs(), volume)
    }
}
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Closed interval. Only an absent lower (upper) endpoint may be −∞ (+∞).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    pub lower: f64,
    pub upper: f64,
}

impl Bounds {
    pub const FREE: Self = Self::new(f64::NEG_INFINITY, f64::INFINITY);
    pub const NONNEGATIVE: Self = Self::at_least(0.);

    pub const fn new(lower: f64, upper: f64) -> Self {
        Self { lower, upper }
    }

    pub const fn fixed(value: f64) -> Self {
        Self::new(value, value)
    }

    pub const fn at_least(value: f64) -> Self {
        Self::new(value, f64::INFINITY)
    }

    pub const fn at_most(value: f64) -> Self {
        Self::new(f64::NEG_INFINITY, value)
    }

    pub fn contains(self, value: f64) -> bool {
        value.is_finite() && self.lower <= value && value <= self.upper
    }

    pub fn validate(self) -> Result<(), Error> {
        if self.lower.is_nan()
            || self.upper.is_nan()
            || self.lower == f64::INFINITY
            || self.upper == f64::NEG_INFINITY
        {
            Err(Error::Str(format!("invalid LP bounds: {self:?}")))
        } else if self.lower > self.upper {
            Err(Error::Infeasible)
        } else {
            Ok(())
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct Space(u64);

impl Space {
    pub(crate) fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(
            NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
                .expect("exhausted LP model identifiers"),
        )
    }

    pub(crate) fn row(self, index: usize) -> RowId {
        RowId(index, self)
    }

    pub(crate) fn column(self, index: usize) -> ColumnId {
        ColumnId(index, self)
    }
}

/// A row in a particular model. A row from another model is never a substitute.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct RowId(usize, Space);

impl RowId {
    pub fn index(self) -> usize {
        self.0
    }
    pub(crate) fn space(self) -> Space {
        self.1
    }
}

/// A column in a particular model.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ColumnId(usize, Space);

impl ColumnId {
    pub fn index(self) -> usize {
        self.0
    }
    pub(crate) fn space(self) -> Space {
        self.1
    }
}

/// A contiguous block of columns in one model. Store this once alongside
/// an ordered input table instead of copying every key into a second index.
/// Later columns appended to the model never extend an existing block.
#[derive(Clone, Copy, Debug)]
pub struct ColumnRange {
    space: Space,
    start: usize,
    end: usize,
}

impl ColumnRange {
    pub fn len(self) -> usize {
        self.end - self.start
    }

    pub fn is_empty(self) -> bool {
        self.start == self.end
    }

    /// Offset relative to the beginning of the block.
    pub fn get(self, offset: usize) -> Option<ColumnId> {
        (offset < self.len()).then(|| self.space.column(self.start + offset))
    }

    pub fn iter(self) -> impl ExactSizeIterator<Item = ColumnId> {
        (self.start..self.end).map(move |i| self.space.column(i))
    }

    /// Check ownership even for a block containing no columns.
    pub fn values(self, point: &LpSolution) -> Option<&[f64]> {
        if point.space != self.space {
            return None;
        }
        point.values.get(self.start..self.end)
    }
}

use crate::lp::{EditSession, LpSolution, ParsedRow, PreparedLp};
use crate::lp_solver::LpSolver;
use crate::numerics::Sum;

/// Canonical rows are equality or ≤. Keep a compact inverse for the original
/// signed price. No separate surplus variable for a one-sided bound.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Image {
    Free,
    Same(usize),
    Negated(usize),
    Band(usize),
}

impl Image {
    pub(crate) fn price(self, prices: &[f64]) -> f64 {
        match self {
            Self::Free => 0.,
            Self::Same(i) => prices[i],
            Self::Negated(i) => -prices[i],
            Self::Band(i) => prices[i] - prices[i + 1],
        }
    }
}

/// A sparse, continuous **minimization** problem. All bounds, costs and
/// coefficients are explicit. A model with no constraints or no columns is
/// valid. Solving consumes the builder and does not choose any game policy.
///
///     use metatorio_solver::{LpSolver, matrix::{Bounds, Matrix}};
///     let mut m = Matrix::new();
///     let x = m.column(Bounds::new(0., 1.), 1.)?;
///     let y = m.column(Bounds::NONNEGATIVE, 4.)?;
///     m.row(Bounds::fixed(3.), [(x, 1.), (y, 1.)])?;
///     let point = m.solve(LpSolver::default())?;
///     assert!((point.cost - 9.).abs() < 1e-6);
///     assert!((point.value(y) - 2.).abs() < 1e-6);
///     # Ok::<(), metatorio_solver::Error>(())
#[derive(Debug)]
pub struct Matrix {
    pub(crate) space: Space,
    pub(crate) defs: Vec<Bounds>,
    pub(crate) objective: Vec<(usize, f64)>,
    pub(crate) rows: Vec<ParsedRow>,
    pub(crate) constant: f64,
    pub(crate) images: Vec<Image>,
}

impl Default for Matrix {
    fn default() -> Self {
        Self {
            space: Space::new(),
            defs: Vec::new(),
            objective: Vec::new(),
            rows: Vec::new(),
            constant: 0.,
            images: Vec::new(),
        }
    }
}

impl Matrix {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_capacity(rows: usize, columns: usize) -> Self {
        Self {
            defs: Vec::with_capacity(columns),
            rows: Vec::with_capacity(rows),
            images: Vec::with_capacity(rows),
            ..Self::default()
        }
    }

    pub fn num_columns(&self) -> usize {
        self.defs.len()
    }
    pub fn num_rows(&self) -> usize {
        self.images.len()
    }

    /// Recover declared signed prices from the canonical equality/upper rows.
    pub(crate) fn declared_prices(&self, prices: &[f64]) -> Vec<f64> {
        self.images
            .iter()
            .map(|image| image.price(prices))
            .collect()
    }

    /// Set the additive constant in the objective.
    pub fn offset(&mut self, value: f64) -> Result<(), Error> {
        if !value.is_finite() {
            return Err(Error::Other("non-finite LP objective offset"));
        }
        self.constant = value;
        Ok(())
    }

    /// Evaluate in caller units on every path, including an edit or a
    /// frontier point solved under a different objective. Fold the offset
    /// before rounding, since it can cancel a much larger linear cost.
    pub(crate) fn objective_value(&self, values: &[f64]) -> Result<f64, Error> {
        let mut cost = Sum::default();
        cost.add(self.constant);
        for &(j, c) in &self.objective {
            cost.add(c * values[j]);
        }
        let value = cost.value();
        if !value.is_finite() {
            return Err(Error::Other("non-finite LP objective value"));
        }
        Ok(value)
    }

    pub fn column(&mut self, bounds: Bounds, cost: f64) -> Result<ColumnId, Error> {
        bounds.validate()?;
        if !cost.is_finite() {
            return Err(Error::Other("non-finite LP cost"));
        }
        let index = self.defs.len();
        self.defs.push(bounds);
        if cost != 0. {
            self.objective.push((index, cost));
        }
        Ok(self.space.column(index))
    }

    pub(crate) fn check_column(&self, id: ColumnId) -> Result<usize, Error> {
        if id.space() != self.space || id.index() >= self.defs.len() {
            return Err(Error::Other("LP column belongs to a different model"));
        }
        Ok(id.index())
    }

    pub fn column_bounds(&self, id: ColumnId) -> Result<Bounds, Error> {
        Ok(self.defs[self.check_column(id)?])
    }

    pub fn column_range(&self, indices: std::ops::Range<usize>) -> Result<ColumnRange, Error> {
        if indices.start > indices.end || indices.end > self.num_columns() {
            return Err(Error::Other("column range outside the model"));
        }
        Ok(ColumnRange {
            space: self.space,
            start: indices.start,
            end: indices.end,
        })
    }

    /// Repeated coordinates add algebraically. Reject foreign coordinates
    /// even if their final coefficient would be zero.
    pub(crate) fn collect_terms(
        &self,
        terms: impl IntoIterator<Item = (ColumnId, f64)>,
    ) -> Result<Vec<(usize, f64)>, Error> {
        let it = terms.into_iter();
        let mut packed = Vec::with_capacity(it.size_hint().0);
        for (id, weight) in it {
            let index = self.check_column(id)?;
            if !weight.is_finite() {
                return Err(Error::Other("non-finite LP coefficient"));
            }
            if weight != 0. {
                packed.push((index, weight));
            }
        }
        coalesce(packed)
    }

    pub fn row(
        &mut self,
        bounds: Bounds,
        terms: impl IntoIterator<Item = (ColumnId, f64)>,
    ) -> Result<RowId, Error> {
        bounds.validate()?;
        let terms = self.collect_terms(terms)?;
        Ok(self.push_row(bounds, terms))
    }

    pub(crate) fn push_row(&mut self, bounds: Bounds, mut terms: Vec<(usize, f64)>) -> RowId {
        let i = self.rows.len();
        let id = self.space.row(self.images.len());
        let upper = bounds.upper;
        let lower = bounds.lower;
        let image = if lower == upper {
            self.rows.push(ParsedRow {
                is_equality: true,
                rhs: upper,
                terms,
            });
            Image::Same(i)
        } else if lower.is_finite() {
            if upper.is_finite() {
                self.rows.push(ParsedRow {
                    is_equality: false,
                    rhs: upper,
                    terms: terms.clone(),
                });
            }
            terms.iter_mut().for_each(|(_, c)| *c = -*c);
            self.rows.push(ParsedRow {
                is_equality: false,
                rhs: -lower,
                terms,
            });
            if upper.is_finite() {
                Image::Band(i)
            } else {
                Image::Negated(i)
            }
        } else if upper.is_finite() {
            self.rows.push(ParsedRow {
                is_equality: false,
                rhs: upper,
                terms,
            });
            Image::Same(i)
        } else {
            Image::Free
        };
        self.images.push(image);
        id
    }

    /// Copy only a *closed* matrix for internal trials with the same columns.
    /// Publicly cloning a mutable builder would allow two conflicting appends
    /// to mint the very same column handle.
    pub(crate) fn copy_for_trial(&self) -> Self {
        Self {
            space: self.space,
            defs: self.defs.clone(),
            objective: self.objective.clone(),
            rows: self.rows.clone(),
            constant: self.constant,
            images: self.images.clone(),
        }
    }

    /// Return a dense primal point and, when available, prices. Structural
    /// zero elimination on this path requires exactly x >= 0 for every column.
    pub fn solve_nonnegative(self, solver: LpSolver) -> Result<crate::PrimalDual, Error> {
        if self.defs.iter().any(|&b| b != Bounds::NONNEGATIVE) {
            return Err(Error::Other(
                "nonnegative solve requires columns with bounds [0, +inf)",
            ));
        }
        self.prepare(solver)?.solve_nonnegative()
    }

    pub fn solve(self, solver: LpSolver) -> Result<LpSolution, Error> {
        self.solve_for_edit(solver, None)
    }

    pub fn solve_for_edit(
        self,
        solver: LpSolver,
        session: Option<&EditSession>,
    ) -> Result<LpSolution, Error> {
        self.prepare(solver)?.solve(session)
    }

    pub(crate) fn prepare(self, solver: LpSolver) -> Result<PreparedLp, Error> {
        crate::control::check_cancelled().map_err(Error::Str)?;
        if !solver.is_available() {
            return Err(Error::Str(solver.unavailable_reason()));
        }
        Ok(PreparedLp {
            matrix: self,
            solver,
        })
    }
}

/// Sort only noncanonical input. A normal row emitted by a column scan
/// bypasses both the sort and the summation path.
pub(crate) fn coalesce(mut terms: Vec<(usize, f64)>) -> Result<Vec<(usize, f64)>, Error> {
    if terms.windows(2).all(|pair| pair[0].0 < pair[1].0) {
        return Ok(terms);
    }
    terms.sort_unstable_by_key(|&(index, _)| index);
    let mut n = 0;
    let mut i = 0;
    while i < terms.len() {
        let (j, first) = terms[i];
        i += 1;
        let mut total = Sum::default();
        total.add(first);
        while i < terms.len() && terms[i].0 == j {
            total.add(terms[i].1);
            i += 1;
        }
        let weight = total.value();
        if !weight.is_finite() {
            return Err(Error::Other("LP coefficient overflow"));
        }
        if weight != 0. {
            terms[n] = (j, weight);
            n += 1;
        }
    }
    terms.truncate(n);
    Ok(terms)
}

/// Accumulator for a row assembled while visiting columns. The owning
/// coordinate system is stored once per row, not once per nonzero.
#[derive(Debug)]
pub struct SparseRow {
    space: Space,
    terms: Vec<(usize, f64)>,
}

/// A linear form for repeated observation on one parameterized matrix.
/// A submitted row needs just its canonical position and sign. Separate
/// terms are owned only for forms that are not individual constraints.
#[derive(Debug)]
pub struct RowReadout {
    space: Space,
    terms: ReadoutTerms,
}

#[derive(Debug)]
enum ReadoutTerms {
    Submitted { index: usize, negated: bool },
    Independent(Vec<(usize, f64)>),
}

impl SparseRow {
    pub fn add(&mut self, column: ColumnId, weight: f64) -> Result<(), Error> {
        if self.space != column.space() {
            return Err(Error::Other("LP column belongs to a different model"));
        }
        if !weight.is_finite() {
            return Err(Error::Other("non-finite LP coefficient"));
        }
        if weight != 0. {
            self.terms.push((column.index(), weight));
        }
        Ok(())
    }

    pub fn add_scaled(&mut self, other: &Self, factor: f64) -> Result<(), Error> {
        if self.space != other.space {
            return Err(Error::Other("LP row belongs to a different model"));
        }
        if !factor.is_finite() {
            return Err(Error::Other("non-finite LP weight"));
        }
        if factor == 0. {
            return Ok(());
        }
        let start = self.terms.len();
        self.terms.reserve(other.terms.len());
        for &(i, x) in &other.terms {
            let c = x * factor;
            if !c.is_finite() || c == 0. {
                self.terms.truncate(start);
                return Err(Error::Other("LP coefficient outside floating point range"));
            }
            self.terms.push((i, c));
        }
        Ok(())
    }
}

impl Matrix {
    pub fn sparse_row(&self) -> SparseRow {
        SparseRow {
            space: self.space,
            terms: Vec::new(),
        }
    }

    pub(crate) fn coalesce_row(&self, row: SparseRow) -> Result<Vec<(usize, f64)>, Error> {
        if row.space != self.space || row.terms.iter().any(|&(j, _)| j >= self.defs.len()) {
            return Err(Error::Other("LP row belongs to a different model"));
        }
        coalesce(row.terms)
    }

    pub fn submit(&mut self, bounds: Bounds, row: SparseRow) -> Result<RowId, Error> {
        bounds.validate()?;
        Ok(self.push_row(bounds, self.coalesce_row(row)?))
    }

    /// Bind the original linear form, before any lower-bound negation.
    /// Free rows are discarded on submission. Use [Self::readout_from_row]
    /// instead if only a measurement, rather than a constraint, is needed.
    pub fn readout(&self, id: RowId) -> Result<RowReadout, Error> {
        if id.space() != self.space {
            return Err(Error::Other("cannot observe a foreign LP row"));
        }
        let (index, negated) = match self.images[id.index()] {
            Image::Same(i) | Image::Band(i) => (i, false),
            Image::Negated(i) => (i, true),
            Image::Free => return Err(Error::Other("free LP row was not retained")),
        };
        Ok(RowReadout {
            space: self.space,
            terms: ReadoutTerms::Submitted { index, negated },
        })
    }

    /// Keep a sparse expression for observation without adding a constraint.
    pub fn readout_from_row(&self, row: SparseRow) -> Result<RowReadout, Error> {
        Ok(RowReadout {
            space: self.space,
            terms: ReadoutTerms::Independent(self.coalesce_row(row)?),
        })
    }

    /// Freeze a closed problem and select the exact equalities to vary.
    /// The order is caller-defined. It need not match the matrix order.
    pub fn parameters(
        self,
        solver: LpSolver,
        rows: impl IntoIterator<Item = RowId>,
    ) -> Result<Parameters, Error> {
        let mut selected = crate::AIndexSet::default();
        for id in rows {
            let Some(&Image::Same(i)) = self.images.get(id.index()) else {
                return Err(Error::Other("expected equality parameter"));
            };
            if id.space() != self.space || !self.rows[i].is_equality || !selected.insert(i) {
                return Err(Error::Other("foreign, repeated or non-equality parameter"));
            }
        }
        let candidates = parallel::Candidates::find(&self.rows, Some(&selected))?;
        let mut base = self.prepare(solver)?;
        let reduction = candidates.apply(&mut base.rows)?;
        // All public row handles have been resolved. A parameter solve
        // never projects prices back through the original row images.
        base.images = Vec::new();
        Ok(Parameters {
            candidates,
            reduction,
            #[cfg(feature = "highs")]
            editable: base.editable(),
            base: Arc::new(base),
            selected,
        })
    }
}

/// Immutable coefficient matrix and checked equality bindings. A failed
/// trial cannot modify a later trial or the original right-hand sides.
#[derive(Debug)]
pub struct Parameters {
    base: Arc<PreparedLp>,
    selected: crate::AIndexSet<usize>,
    candidates: parallel::Candidates,
    reduction: parallel::Reduction,
    #[cfg(feature = "highs")]
    editable: bool,
}

impl Parameters {
    /// Evaluate only the terms in a selected block of columns, in original
    /// row units. Neither external columns nor the RHS are implicitly added.
    pub fn contribution(
        &self,
        form: &RowReadout,
        columns: ColumnRange,
        point: &LpSolution,
    ) -> Result<f64, Error> {
        if self.base.space != form.space
            || self.base.space != columns.space
            || columns.values(point).is_none()
        {
            return Err(Error::Other(
                "row, block and point must belong to this matrix",
            ));
        }
        let (terms, negated) = match &form.terms {
            ReadoutTerms::Submitted { index, negated } => {
                let row = self
                    .reduction
                    .original(*index)
                    .unwrap_or(&self.base.rows[*index]);
                (&row.terms, *negated)
            }
            ReadoutTerms::Independent(terms) => (terms, false),
        };
        let mut sum = Sum::default();
        for &(j, c) in terms {
            // Both forms have been coalesced in ascending column order.
            if j >= columns.end {
                break;
            }
            if j >= columns.start {
                sum.add((if negated { -c } else { c }) * point.values[j]);
            }
        }
        let value = sum.value();
        if !value.is_finite() {
            return Err(Error::Other("non-finite LP row contribution"));
        }
        Ok(value)
    }

    pub fn solve(&self, rhs: &[f64], _session: Option<&EditSession>) -> Result<LpSolution, Error> {
        if rhs.len() != self.selected.len() || rhs.iter().any(|v| !v.is_finite()) {
            return Err(Error::Other(
                "wrong number of parameters or non-finite right-hand side",
            ));
        }
        let mut updates = self
            .selected
            .iter()
            .copied()
            .zip(rhs.iter().copied())
            .collect();
        if !self.candidates.retarget(
            &self.base.rows,
            &self.reduction,
            &self.selected,
            rhs,
            &mut updates,
        ) {
            // The new RHS changes which subtractions are exact. Rebuild a
            // trial without touching the original template or the readouts.
            let mut lp = self.base.as_ref().clone();
            self.reduction.restore(&mut lp.rows);
            for (&index, &value) in self.selected.iter().zip(rhs) {
                lp.rows[index].rhs = value;
            }
            return lp.solve(_session);
        }
        let point = self.solve_in_basis(updates, _session)?;
        self.reduction.verify_with(&point, |index| {
            self.selected.get_index_of(&index).map(|i| rhs[i])
        })?;
        Ok(point)
    }

    fn solve_in_basis(
        &self,
        updates: Vec<(usize, f64)>,
        _session: Option<&EditSession>,
    ) -> Result<LpSolution, Error> {
        #[cfg(feature = "highs")]
        if self.editable
            && let Some(session) = _session
        {
            return session.solve_parameters(&self.base, updates);
        }
        let mut lp = std::borrow::Cow::Borrowed(self.base.as_ref());
        for (index, value) in updates {
            if lp.rows[index].rhs != value {
                lp.to_mut().rows[index].rhs = value;
            }
        }
        lp.solve_cold()
    }
}
