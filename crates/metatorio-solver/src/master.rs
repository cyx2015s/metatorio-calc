//! Incremental continuous minimization and plug-in pricing.
//!
//! A restricted problem is just a sparse matrix. Rows and columns have
//! independent, possibly signed, two-sided bounds. There are no implicit
//! sources, sinks or "missing" rows. Add all required rows explicitly.
//!
//! Use [`Restricted`] directly to control admission, feasibility recovery or
//! row discovery. For fixed rows and delayed columns, [`Generation`] drives
//! any number of [`Pricing`] implementations against the same dual vector.

use crate::Error;
use crate::lp::BoundScale;
use crate::matrix::{Bounds, ColumnId, RowId, Space};
use crate::numerics::{LimitValue, Sum};
use highs::{ColProblem, Model};
use indexmap::IndexMap;

mod backend;
mod pricing;
#[cfg(test)]
mod tests;
pub use pricing::{Coverage, FamilyId, Generated, Generation, GenerationLimits, Offers, Pricing};

fn check_cancelled() -> Result<(), Error> {
    crate::control::check_cancelled().map_err(Error::Str)
}

type Sums = IndexMap<usize, Sum, ahash::RandomState>;

fn accumulate(
    sums: &mut Sums,
    terms: impl IntoIterator<Item = (RowId, f64)>,
    space: Space,
    size: usize,
) -> Result<(), Error> {
    sums.clear();
    for (n, (id, a)) in terms.into_iter().enumerate() {
        if n % 4096 == 4095 {
            check_cancelled()?;
        }
        if id.space() != space || id.index() >= size {
            return Err(Error::Other("column refers to an unknown or foreign row"));
        }
        if !a.is_finite() {
            return Err(Error::Str(format!(
                "non-finite LP coefficient {a} at row {}",
                id.index()
            )));
        }
        if a != 0. {
            sums.entry(id.index()).or_default().add(a);
        }
    }
    Ok(())
}

pub use crate::matrix::Phase;

/// Dual prices in declaration order and in the caller's original row units.
/// A binding lower bound has a nonnegative price, an upper bound nonpositive.
#[derive(Clone, Copy, Debug)]
pub struct Prices<'a> {
    space: Space,
    phase: Phase,
    values: &'a [f64],
}

impl<'a> Prices<'a> {
    pub fn phase(self) -> Phase {
        self.phase
    }

    pub fn get(self, row: RowId) -> Result<f64, Error> {
        if row.space() != self.space {
            return Err(Error::Other("price requested for a different LP"));
        }
        self.values
            .get(row.index())
            .copied()
            .ok_or(Error::Other("row added after the solve"))
    }

    /// For kernels which have already established the correspondence of
    /// their dense indices. Includes explicit zeroes.
    pub fn as_slice(self) -> &'a [f64] {
        self.values
    }

    /// c - Aᵀπ in this phase. The coefficients are in original row units.
    /// A delayed variable at zero with negative reduced cost merits admission.
    pub fn reduced_cost(
        self,
        cost: f64,
        terms: impl IntoIterator<Item = (RowId, f64)>,
    ) -> Result<f64, Error> {
        if !cost.is_finite() {
            return Err(Error::Other("non-finite column cost"));
        }
        let mut sum = Sum::default();
        if self.phase == Phase::Cost {
            sum.add(cost);
        }
        let mut sums = Sums::default();
        accumulate(&mut sums, terms, self.space, self.values.len())?;
        for (&i, a) in &sums {
            sum.add(-a.value() * self.values[i]);
        }
        let result = sum.value();
        if !result.is_finite() {
            return Err(Error::Other("non-finite reduced cost"));
        }
        Ok(result)
    }
}

/// A solution belongs to exactly one restricted matrix and to its prefix of
/// columns and rows at the time of the solve. Appending cannot mutate it.
#[derive(Debug)]
pub struct Point {
    space: Space,
    pub cost: f64,
    solution: Option<highs::Solution>,
    prices: Vec<f64>,
}

impl Point {
    pub fn prices(&self) -> Prices<'_> {
        Prices {
            space: self.space,
            phase: Phase::Cost,
            values: &self.prices,
        }
    }

    pub fn value(&self, column: ColumnId) -> Result<f64, Error> {
        self.lookup(column, self.primal())
    }

    pub fn reduced_cost(&self, column: ColumnId) -> Result<f64, Error> {
        self.lookup(column, self.reduced_costs())
    }

    fn lookup(&self, column: ColumnId, values: &[f64]) -> Result<f64, Error> {
        if column.space() != self.space {
            return Err(Error::Other("column from a different LP"));
        }
        values
            .get(column.index())
            .copied()
            .ok_or(Error::Other("column added after the solve"))
    }

    pub fn primal(&self) -> &[f64] {
        self.solution.as_ref().map_or(&[], highs::Solution::columns)
    }

    /// A negative reduced cost can be optimal at a finite upper bound.
    pub fn reduced_costs(&self) -> &[f64] {
        self.solution
            .as_ref()
            .map_or(&[], highs::Solution::dual_columns)
    }
}

#[derive(Debug)]
pub struct Repair {
    space: Space,
    pub violation: f64,
    prices: Vec<f64>,
}

impl Repair {
    pub fn prices(&self) -> Prices<'_> {
        Prices {
            space: self.space,
            phase: Phase::Feasibility,
            values: &self.prices,
        }
    }
}

/// Row-specific numerical settings. None change the supplied feasible set.
#[derive(Clone, Copy, Debug)]
pub struct RowOptions {
    /// Exact power of two multiplying both the row and its bounds internally.
    /// Prices and artificial violation costs are recovered in original units.
    pub unit: f64,
    /// Store coefficients for an independent primal check in original units.
    /// An adapter with its own certificate can avoid this duplicate storage.
    pub audit: bool,
    /// Always relax this row during compact feasibility recovery. Such rows
    /// are relaxed last to keep a stable order as extra rows are added.
    pub retain_relief: bool,
}

impl Default for RowOptions {
    fn default() -> Self {
        Self {
            unit: 1.,
            audit: true,
            retain_relief: false,
        }
    }
}

/// Binary row-scale suggestions when a large endpoint exhausts the common
/// bound range. Compute once from all *known* finite endpoints. Suggestions
/// are optional. Later submissions must still be representable.
pub struct RowUnits(BoundScale);

impl RowUnits {
    pub fn new(bounds: impl IntoIterator<Item = f64>) -> Self {
        Self(BoundScale::for_bounds(bounds.into_iter()))
    }

    pub fn suggest(&self, bounds: Bounds, coefficients: impl IntoIterator<Item = f64>) -> f64 {
        self.0.limit_unit(
            [bounds.lower, bounds.upper]
                .into_iter()
                .filter(|x| x.is_finite()),
            coefficients,
        )
    }
}

struct Row {
    raw: highs::Row,
    bounds: Bounds,
    unit: f64,
    retain_relief: bool,
    audit: Option<usize>,
}

struct Audit {
    row: usize,
    terms: Vec<(usize, f64)>,
}

/// Incremental sparse HiGHS model. Each added row has a zero coefficient
/// in every earlier column. A column may name the same row several times.
/// Coalesce in original units before checking native representability.
pub struct Restricted {
    space: Space,
    problem: ColProblem,
    model: Option<Model>,
    rows: Vec<Row>,
    audits: Vec<Audit>,
    column_bounds: Vec<Bounds>,
    nnz: usize,
    // Reused scratch. Only the largest single column, no catalog-sized
    // lookup table and no allocation per pricing candidate.
    sums: Sums,
    factors: Vec<(highs::Row, f64)>,
    // Extrema of nonzero finite endpoints in the submitted matrix.
    smallest: f64,
    largest: f64,
    scale: BoundScale,
    refined: bool,
    offset: f64,
    all_allow_zero: bool,
    compact: bool,
    equality_heavy: bool,
    prefer_fresh_presolve: bool,
    primal_reoptimization: bool,
    tight_tolerances: bool,
}

impl Default for Restricted {
    fn default() -> Self {
        Self::new()
    }
}

impl Restricted {
    pub fn new() -> Self {
        Self {
            space: Space::new(),
            problem: ColProblem::new(),
            model: None,
            rows: Vec::new(),
            audits: Vec::new(),
            column_bounds: Vec::new(),
            nnz: 0,
            sums: IndexMap::default(),
            factors: Vec::new(),
            smallest: f64::INFINITY,
            largest: 0.,
            scale: BoundScale::for_bounds(std::iter::empty()),
            refined: false,
            offset: 0.,
            all_allow_zero: true,
            compact: false,
            equality_heavy: false,
            prefer_fresh_presolve: false,
            primal_reoptimization: false,
            tight_tolerances: true,
        }
    }

    pub fn num_rows(&self) -> usize {
        self.rows.len()
    }
    pub fn num_cols(&self) -> usize {
        self.problem.num_cols()
    }

    pub fn row(&self, index: usize) -> Option<RowId> {
        (index < self.num_rows()).then(|| self.space.row(index))
    }

    /// Add a constant to the minimized objective. It is irrelevant to
    /// pricing and must never enter the feasibility objective.
    pub fn set_offset(&mut self, offset: f64) -> Result<(), Error> {
        if !offset.is_finite() {
            return Err(Error::Other("non-finite objective offset"));
        }
        self.offset = offset;
        Ok(())
    }

    /// If the origin satisfies all column bounds, rows containing zero
    /// need no artificial columns to make Phase I feasible.
    pub fn use_compact_phase_one(&mut self) {
        self.compact = true;
    }

    pub fn set_prefer_fresh_presolve(&mut self, value: bool) {
        self.prefer_fresh_presolve = value;
    }

    pub fn use_primal_reoptimization(&mut self) {
        self.primal_reoptimization = true;
    }

    /// Bias warm-start time limits and scaling towards degenerate equalities.
    pub fn set_equality_heavy(&mut self, value: bool) {
        self.equality_heavy = value;
    }

    /// Use tight numerical tolerances by default. Specialized clients with
    /// their own residual checks may request the backend defaults instead.
    pub fn set_tight_tolerances(&mut self, value: bool) {
        if self.tight_tolerances != value {
            self.model = None;
            self.tight_tolerances = value;
        }
    }

    /// Restart once with finer common bound units. A caller must then
    /// repeat its original feasibility and pricing checks.
    pub fn refine_bound_scale(&mut self) -> bool {
        if !self.scale.refine() {
            return false;
        }
        self.model = None;
        self.refined = true;
        true
    }

    fn observe_bounds(&mut self, bounds: Bounds) {
        let mut changed = false;
        for x in [bounds.lower.abs(), bounds.upper.abs()] {
            if x != 0. && x.is_finite() && (x < self.smallest || x > self.largest) {
                self.smallest = self.smallest.min(x);
                self.largest = self.largest.max(x);
                changed = true;
            }
        }
        if changed {
            self.scale = BoundScale::for_bounds([self.smallest, self.largest].into_iter());
            if self.refined {
                self.scale.refine();
            }
            self.model = None;
        }
    }

    pub fn add_row(&mut self, bounds: Bounds) -> Result<RowId, Error> {
        self.add_row_with(bounds, RowOptions::default())
    }

    pub fn add_row_with(&mut self, bounds: Bounds, options: RowOptions) -> Result<RowId, Error> {
        let i = self.num_rows();
        check_native_size(i, 1)?;
        let native_bounds = row_bounds(i, bounds, options.unit)?;
        self.push_row(bounds, native_bounds, options);
        Ok(self.space.row(i))
    }

    fn push_row(&mut self, bounds: Bounds, native: Bounds, options: RowOptions) {
        self.observe_bounds(native);
        let raw = self.problem.add_row(native.lower..=native.upper);
        // A bad hot start may be discarded. The append-only matrix remains
        // authoritative for retries, presolve and both feasibility phases.
        if let Some(model) = &mut self.model
            && model.try_add_row(native.lower..=native.upper, []) != Ok(raw)
        {
            self.model = None;
        }
        let audit = options.audit.then(|| {
            self.audits.push(Audit {
                row: self.rows.len(),
                terms: Vec::new(),
            });
            self.audits.len() - 1
        });
        self.rows.push(Row {
            raw,
            bounds,
            unit: options.unit,
            retain_relief: options.retain_relief,
            audit,
        });
    }

    pub fn add_column(
        &mut self,
        bounds: Bounds,
        cost: f64,
        terms: impl IntoIterator<Item = (RowId, f64)>,
    ) -> Result<ColumnId, Error> {
        self.add_column_with_rows(bounds, cost, terms, &[])
    }

    /// Atomically add a column and any rows discovered with it. Each new
    /// row is zero on older columns. New row IDs are available from
    /// [`Self::row`] starting at the previous row count. This does not
    /// supply missing coefficients on *existing* columns.
    pub fn add_column_with_rows(
        &mut self,
        bounds: Bounds,
        cost: f64,
        terms: impl IntoIterator<Item = (RowId, f64)>,
        new_rows: &[(Bounds, RowOptions, f64)],
    ) -> Result<ColumnId, Error> {
        let j = self.num_cols();
        let first = self.num_rows();
        check_native_size(j, 1)?;
        check_native_size(first, new_rows.len())?;
        if j.is_multiple_of(4096) {
            check_cancelled()?;
        }
        validate_bounds(bounds)?;
        if !cost.is_finite() || cost.abs() >= 1e20 {
            return Err(Error::UnsupportedModel(format!(
                "invalid native LP cost {cost} for column {j}"
            )));
        }
        accumulate(&mut self.sums, terms, self.space, first)?;
        self.factors.clear();
        for (&i, sum) in &self.sums {
            let a = sum.value();
            if a != 0. {
                let row = &self.rows[i];
                self.factors
                    .push((row.raw, native_coefficient(i, j, a, row.unit)?));
            }
        }
        for (k, &(bounds, options, a)) in new_rows.iter().enumerate() {
            row_bounds(first + k, bounds, options.unit)?;
            native_coefficient(first + k, j, a, options.unit)?;
        }
        check_native_size(self.nnz, self.factors.len() + new_rows.len())?;

        // Nothing after this point can reject a subset of the column.
        self.observe_bounds(bounds);
        if self.prefer_fresh_presolve || j + 1 >= backend::FRESH_PRESOLVE_COLS {
            self.model = None;
        }
        for (k, &(bounds, options, a)) in new_rows.iter().enumerate() {
            let native = Bounds::new(bounds.lower * options.unit, bounds.upper * options.unit);
            self.push_row(bounds, native, options);
            if a != 0. {
                self.factors
                    .push((self.rows[first + k].raw, a * options.unit));
                self.sums.entry(first + k).or_default().add(a);
            }
        }
        if !self.audits.is_empty() {
            for (&i, sum) in &self.sums {
                if let Some(check) = self.rows[i].audit {
                    let a = sum.value();
                    if a != 0. {
                        self.audits[check].terms.push((j, a));
                    }
                }
            }
        }
        if bounds != Bounds::NONNEGATIVE {
            self.column_bounds.resize(j, Bounds::NONNEGATIVE);
            self.column_bounds.push(bounds);
            self.all_allow_zero &= bounds.contains(0.);
        }
        self.nnz += self.factors.len();
        self.problem
            .add_column(cost, bounds.lower..=bounds.upper, &self.factors);
        if let Some(model) = &mut self.model
            && model
                .try_add_column(
                    cost,
                    bounds.lower..=bounds.upper,
                    self.factors.iter().copied(),
                )
                .is_err()
        {
            self.model = None;
        }
        Ok(self.space.column(j))
    }

    fn verify_rows(&self, primal: &[f64]) -> Result<(), Error> {
        for (i, check) in self.audits.iter().enumerate() {
            if i.is_multiple_of(4096) {
                check_cancelled()?;
            }
            let mut value = LimitValue::default();
            for (n, &(col, weight)) in check.terms.iter().enumerate() {
                if n % 4096 == 4095 {
                    check_cancelled()?;
                }
                let x = primal[col];
                let range = self
                    .column_bounds
                    .get(col)
                    .copied()
                    .unwrap_or(Bounds::NONNEGATIVE);
                value.add(weight, x, x.clamp(range.lower, range.upper));
            }
            let range = self.rows[check.row].bounds;
            for (bound, direction) in [(range.lower, -1.), (range.upper, 1.)] {
                if bound.is_finite()
                    && let Some(excess) = value.excess(bound, direction)
                {
                    return Err(Error::Str(format!(
                        "cannot verify restricted master row {} (residual {excess})",
                        check.row
                    )));
                }
            }
        }
        Ok(())
    }
}

fn check_native_size(existing: usize, added: usize) -> Result<(), Error> {
    if existing.saturating_add(added) > i32::MAX as usize {
        return Err(Error::UnsupportedModel(
            "LP exceeds native HiGHS index range".into(),
        ));
    }
    Ok(())
}

fn validate_bounds(bounds: Bounds) -> Result<(), Error> {
    bounds.validate()?;
    if [bounds.lower, bounds.upper]
        .iter()
        .any(|v| v.is_finite() && v.abs() >= 1e20)
    {
        return Err(Error::UnsupportedModel(format!(
            "finite bound would become infinite in HiGHS: {bounds:?}"
        )));
    }
    Ok(())
}

fn row_bounds(i: usize, bounds: Bounds, unit: f64) -> Result<Bounds, Error> {
    bounds.validate()?;
    // The artificial variable also uses this multiplier.
    if !(unit > 1e-9 && unit < 1e15 && unit.to_bits() & ((1_u64 << 52) - 1) == 0) {
        return Err(Error::UnsupportedModel(format!(
            "invalid binary scale {unit} for row {i}"
        )));
    }
    let scaled = Bounds::new(bounds.lower * unit, bounds.upper * unit);
    if scaled.lower / unit != bounds.lower || scaled.upper / unit != bounds.upper {
        return Err(Error::UnsupportedModel(format!(
            "lossy bound scale {unit} for row {i}: {bounds:?}"
        )));
    }
    validate_bounds(scaled)?;
    Ok(scaled)
}

fn native_coefficient(i: usize, j: usize, a: f64, unit: f64) -> Result<f64, Error> {
    let value = a * unit;
    // The cold path passes the sparse matrix to HiGHS *before* tuning its
    // options. Apply that same envelope on warm starts and in Phase I.
    if a != 0. && !(value.abs() > 1e-9 && value.abs() < 1e15) {
        return Err(Error::UnsupportedModel(format!(
            "LP coefficient {a} at row {i}, column {j} is outside the HiGHS range after scaling by {unit}"
        )));
    }
    Ok(value)
}
