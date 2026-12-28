//! Representability at the point HiGHS reads the matrix. The Rust
//! high-level constructors call Highs_passLp before any solver options can
//! be changed. highs-sys 1.15 defaults are strict on both sides: entries
//! with |a| <= 1e-9 disappear, |a| >= 1e15 fails, and finite endpoints or
//! costs with |v| >= 1e20 are interpreted as infinite. A feasible primal
//! witness cannot detect the loss of a cheaper, unused direction.

use super::{ParsedRow, VariableDefinition};
use crate::{Error, matrix::Bounds};
use highs::{Model, RowProblem, Sense};

const SMALL: f64 = 1e-9;
const LARGE: f64 = 1e15;
const INFINITE: f64 = 1e20;

pub(crate) fn check_native_size(existing: usize, added: usize) -> Result<(), Error> {
    if existing.saturating_add(added) > i32::MAX as usize {
        return Err(Error::UnsupportedModel(
            "LP exceeds native HiGHS index range".into(),
        ));
    }
    Ok(())
}

pub(crate) fn bounds(axis: &str, i: usize, b: Bounds) -> Result<(), Error> {
    b.validate()?;
    if [b.lower, b.upper]
        .iter()
        .any(|v| v.is_finite() && v.abs() >= INFINITE)
    {
        return Err(Error::UnsupportedModel(format!(
            "finite bound would become infinite in HiGHS at {axis} {i}: {b:?}"
        )));
    }
    Ok(())
}

pub(crate) fn cost(j: usize, c: f64) -> Result<(), Error> {
    if !c.is_finite() || c.abs() >= INFINITE {
        return Err(Error::UnsupportedModel(format!(
            "invalid native HiGHS cost {c} for column {j}"
        )));
    }
    Ok(())
}

#[inline]
pub(crate) fn retained(value: f64) -> bool {
    value.abs() > SMALL && value.abs() < LARGE
}

#[inline]
pub(crate) fn coefficient(i: usize, j: usize, a: f64, unit: f64) -> Result<f64, Error> {
    let value = a * unit;
    if a != 0. && !retained(value) {
        return Err(Error::UnsupportedModel(format!(
            "LP coefficient {a} at row {i}, column {j} is outside the HiGHS range after scaling by {unit}"
        )));
    }
    Ok(value)
}

// Cold failure only. A complete matrix may change a column's unit without
// guessing the scale of future terms. For x = u*z multiply the entire
// column and its cost by u, and divide *both* bounds by u. Choose powers
// of two, never shrink a price or expand a finite bound. Row duals are
// unchanged. The builder rechecks *all* entries, including underflow of
// an endpoint and columns with too wide a range for this substitution.
pub(super) fn larger_units(
    n: usize,
    objective: &[(usize, f64)],
    rows: &[ParsedRow],
) -> Result<Option<Vec<f64>>, Error> {
    let mut units: Option<Vec<f64>> = None;
    for (i, row) in rows.iter().enumerate() {
        if i.is_multiple_of(4096) {
            crate::control::check_cancelled().map_err(Error::Str)?;
        }
        for &(j, a) in &row.terms {
            if a != 0. && a.abs() <= SMALL {
                let u = &mut units.get_or_insert_with(|| vec![1.; n])[j];
                if *u * a.abs() < 1. {
                    *u = 2f64.powi((-a.abs().log2().floor()).min(1023.) as i32);
                }
            }
        }
    }
    let Some(mut units) = units else {
        return Ok(None);
    };
    let mut fit = |j: usize, x: f64, limit: f64| {
        if units[j] > 1. && x.abs() * units[j] >= limit {
            let e = (limit / x.abs()).log2().ceil() - 1.;
            units[j] = 2f64.powi(e.clamp(0., 1023.) as i32);
        }
    };
    for (i, row) in rows.iter().enumerate() {
        if i.is_multiple_of(4096) {
            crate::control::check_cancelled().map_err(Error::Str)?;
        }
        for &(j, a) in &row.terms {
            fit(j, a, LARGE);
        }
    }
    for &(j, c) in objective {
        fit(j, c, INFINITE);
    }
    Ok(Some(units))
}

/// Build the native row problem directly. The sparse matrix has already
/// coalesced repeated terms. Keeping its row order allows hot updates and
/// dual lookups without building a second set of symbolic expressions.
pub(super) fn model(
    defs: &[VariableDefinition],
    objective: &[(usize, f64)],
    rows: &[ParsedRow],
    units: Option<&[f64]>,
    blocks: Option<&[f64]>,
) -> Result<Model, Error> {
    check_native_size(0, defs.len())?;
    check_native_size(0, rows.len())?;
    let unit = |i: usize| units.map_or(1., |u| u[i]);
    let factor = |i: usize| blocks.map_or(1., |b| b[i]);
    let mut problem = RowProblem::new();
    let mut costs = vec![0.; defs.len()];
    for &(j, c) in objective {
        costs[j] = c * unit(j);
        cost(j, costs[j])?;
    }
    let mut columns = Vec::with_capacity(defs.len());
    for (j, (&d, c)) in defs.iter().zip(costs).enumerate() {
        if j.is_multiple_of(4096) {
            crate::control::check_cancelled().map_err(Error::Str)?;
        }
        let u = unit(j);
        let block = factor(j);
        let convert = |v: f64| v / u * block;
        let native = Bounds::new(convert(d.lower), convert(d.upper));
        if native.lower / block * u != d.lower || native.upper / block * u != d.upper {
            return Err(Error::UnsupportedModel(format!(
                "lossy HiGHS bound conversion at column {j}: {d:?}"
            )));
        }
        bounds("column", j, native)?;
        columns.push(problem.add_column(c, native.lower..=native.upper));
    }
    let mut nnz = 0;
    let mut factors = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        if i.is_multiple_of(4096) {
            crate::control::check_cancelled().map_err(Error::Str)?;
        }
        let Some(&(first, _)) = row.terms.first() else {
            if row.rhs < 0. || (row.is_equality && row.rhs != 0.) {
                return Err(Error::Infeasible);
            }
            continue;
        };
        let rhs = row.rhs * factor(first);
        if !rhs.is_finite() {
            return Err(Error::UnsupportedModel(format!(
                "non-finite HiGHS bound at row {i}"
            )));
        }
        let range = if row.is_equality {
            Bounds::fixed(rhs)
        } else {
            Bounds::at_most(rhs)
        };
        bounds("row", i, range)?;
        check_native_size(nnz, row.terms.len())?;
        nnz += row.terms.len();
        factors.clear();
        for &(j, a) in &row.terms {
            if a != 0. {
                factors.push((columns[j], coefficient(i, j, a, unit(j))?));
            }
        }
        problem.add_row(range.lower..=range.upper, &factors);
    }
    problem
        .try_optimise(Sense::Minimise)
        .map_err(|e| Error::Str(format!("HiGHS error while building model: {e:?}")))
}
