//! Give small production rates enough headroom above an *absolute* LP
//! feasibility tolerance. HiGHS applies 2^k to all finite row AND variable
//! bounds, then returns x and the objective in the original units. No change
//! to A, c, the feasible production ratios or prices per unit of demand.
//!
//! Bound scaling must be identical in both phases of a restricted master.
//! Otherwise one phase may regard a missing producer as a feasible zero.
use super::{ParsedRow, ResolutionError, VariableDefinition};

#[derive(Debug, Clone, Copy)]
pub(crate) struct BoundScale {
    exponent: i32,
    refined: i32,
    limited: bool,
}

impl BoundScale {
    pub(crate) fn for_lp(defs: &[VariableDefinition], rows: &[ParsedRow]) -> Self {
        Self::for_bounds(
            rows.iter()
                .map(|row| row.rhs)
                .chain(defs.iter().flat_map(|v| [v.get_min(), v.get_max()])),
        )
    }

    pub(crate) fn for_bounds(bounds: impl Iterator<Item = f64>) -> Self {
        let mut small = f64::INFINITY;
        let mut large = 0.0_f64;
        for value in bounds {
            let x = value.abs();
            if x > 0. && x.is_finite() {
                small = small.min(x);
                large = large.max(x);
            }
        }
        // Target the smallest nonzero bound near 2^20. Keep an ordinary
        // solve below 2^40; on a failed certificate, permit 2^63 (the
        // largest binary power below 10% of HiGHS' 1e20 bound cutoff).
        // Never decrease a bound with the global change of units.
        let shift = |cap: f64| {
            if large == 0. || small >= 1_048_576. {
                return 0;
            }
            (20. - small.log2().floor())
                .min(cap - large.log2().ceil())
                .clamp(0., 1023.) as i32
        };
        let refined = shift(63.);
        Self {
            exponent: if small < 1. / 1024. { shift(40.) } else { 0 },
            refined,
            limited: shift(f64::INFINITY) > refined,
        }
    }

    /// A very large budget can exhaust the common bound range while
    /// coupling the entire production graph. Rescale that inequality, not
    /// its variables. Keep both endpoints, every coefficient and the cost
    /// of any slack. Aim for a largest endpoint around 2^16. Keep
    /// scaled nonzero coefficients at or above 2^-24 (over 59 times
    /// the HiGHS 1e-9 cutoff). Leave already smaller entries alone.
    /// This only applies when the global 2^63 ceiling limits scaling.
    /// After a solve, verify the unscaled inequality and multiply its
    /// dual by this same factor. Never shrink a small endpoint or entry.
    pub(crate) fn limit_unit(
        self,
        bounds: impl IntoIterator<Item = f64>,
        coefficients: impl IntoIterator<Item = f64>,
    ) -> f64 {
        if !self.limited {
            return 1.;
        }
        let mut largest = 0_f64;
        for x in bounds {
            if x != 0. && x.abs() < 1. {
                return 1.;
            }
            largest = largest.max(x.abs());
        }
        if largest <= 1_048_576. {
            return 1.;
        }
        let smallest = coefficients
            .into_iter()
            .map(f64::abs)
            .filter(|&x| x > 0.)
            .fold(1_f64, f64::min);
        let shift = (largest.log2().ceil() - 16.)
            .min(24. + smallest.log2().floor())
            .clamp(0., 24.);
        2f64.powi(-(shift as i32))
    }

    pub(super) fn exponent(self) -> i32 {
        self.exponent
    }

    pub(crate) fn refine(&mut self) -> bool {
        if self.exponent == self.refined {
            return false;
        }
        self.exponent = self.refined;
        true
    }

    /// In a rare failed solve a second, *independent* demand may have
    /// exhausted the common bound range. Find the blocks of the submitted
    /// matrix, including expression, transport, and side rows. This never
    /// runs on a passing witness, or during column generation where a
    /// future candidate could connect two currently separate blocks.
    ///
    /// For block B let z_B = f_B x_B. Multiplying every bound in B by f_B
    /// leaves its matrix and unit prices unchanged. The feasible region
    /// is a Cartesian product. Each block independently minimizes c_B x_B,
    /// equivalently c_B z_B, with identical reduced costs and row duals.
    /// Recover x before checking feasibility and computing the objective.
    pub(super) fn independent_units(
        self,
        defs: &[VariableDefinition],
        rows: &[ParsedRow],
    ) -> Result<Option<Vec<f64>>, ResolutionError> {
        if !self.limited {
            return Ok(None);
        }

        fn root(parent: &mut [usize], mut i: usize) -> usize {
            while parent[i] != i {
                parent[i] = parent[parent[i]];
                i = parent[i];
            }
            i
        }
        let mut parent: Vec<_> = (0..defs.len()).collect();
        for (index, row) in rows.iter().enumerate() {
            if index.is_multiple_of(4096) {
                crate::control::check_cancelled().map_err(ResolutionError::Str)?;
            }
            if let Some((&(first, _), rest)) = row.terms.split_first() {
                let head = root(&mut parent, first);
                for &(i, _) in rest {
                    let other = root(&mut parent, i);
                    parent[other] = head;
                }
            }
        }
        let mut ranges = vec![(f64::INFINITY, 0.0_f64); defs.len()];
        let mut record = |i: usize, value: f64| {
            let x = value.abs();
            if x > 0. && x.is_finite() {
                let (small, large) = &mut ranges[root(&mut parent, i)];
                *small = small.min(x);
                *large = large.max(x);
            }
        };
        for (i, d) in defs.iter().enumerate() {
            record(i, d.get_min());
            record(i, d.get_max());
        }
        for row in rows {
            if let Some(&(first, _)) = row.terms.first() {
                record(first, row.rhs);
            }
        }
        let mut units = vec![1.; defs.len()];
        let mut changed = false;
        for (i, (small, large)) in ranges.into_iter().enumerate() {
            if large == 0. {
                continue;
            }
            let shift = Self::for_bounds([small, large].into_iter()).refined;
            if shift > self.exponent {
                units[i] = 2f64.powi(shift - self.exponent);
                changed = true;
            }
        }
        if !changed {
            return Ok(None);
        }
        for i in 0..defs.len() {
            units[i] = units[root(&mut parent, i)];
        }
        Ok(Some(units))
    }

    pub(crate) fn apply(self, model: &mut highs::Model) -> Result<(), ResolutionError> {
        if self.exponent != 0 {
            model
                .try_set_option("primal_feasibility_tolerance", 1e-10_f64)
                .map_err(|e| {
                    ResolutionError::Str(format!("HiGHS primal_feasibility_tolerance: {e:?}"))
                })?;
            model
                .try_set_option("user_bound_scale", self.exponent)
                .map_err(|e| ResolutionError::Str(format!("HiGHS user_bound_scale: {e:?}")))?;
        }
        Ok(())
    }
}

/// The last-resort solve disables both presolve and HiGHS scaling.
/// After W -> MW row conversion an external source may have a sole
/// coefficient of 1e-6 against loads of several thousand. Equilibrate only
/// tiny columns whose bounds (zero or infinite) are invariant. Changing a
/// column unit changes its cost too, never the dual units of its rows.
pub(super) fn manual_column_units(
    defs: &[VariableDefinition],
    rows: &[ParsedRow],
    costs: &[(usize, f64)],
) -> Vec<f64> {
    let mut unit = vec![0.0_f64; defs.len()];
    for row in rows {
        for &(i, a) in &row.terms {
            unit[i] = unit[i].max(a.abs());
        }
    }
    for (a, def) in unit.iter_mut().zip(defs) {
        let scalable = [def.get_min(), def.get_max()]
            .into_iter()
            .all(|x| x == 0. || x.is_infinite());
        *a = if scalable && *a > 0. && *a < 1e-4 {
            2_f64.powi((-a.log2().floor()).min(1023.) as i32)
        } else {
            1.
        };
    }
    for &(i, cost) in costs {
        if (cost * unit[i]).abs() >= 1e15 {
            unit[i] = 1.;
        }
    }
    unit
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_side_row_joins_previously_independent_bound_ranges() {
        use crate::lp_model::variable;
        let defs = [
            variable().min(0.),
            variable().min(0.),
            variable().min(0.).max(2f64.powi(55)),
        ];
        let mut rows = vec![
            ParsedRow {
                terms: vec![(0, 1.), (1, -1.)],
                rhs: 2f64.powi(-30),
                is_equality: true,
            },
            ParsedRow {
                terms: vec![(2, 1.)],
                rhs: 2f64.powi(51),
                is_equality: true,
            },
        ];
        let mut scale = BoundScale::for_lp(&defs, &rows);
        assert!(scale.refine());
        assert_eq!(scale.exponent(), 8);
        let extra = scale.independent_units(&defs, &rows).unwrap().unwrap();
        assert_eq!(extra, [2f64.powi(42), 2f64.powi(42), 1.]);
        assert_eq!(
            rows[0].rhs * 2f64.powi(scale.exponent()) * extra[0],
            2f64.powi(20)
        );
        rows.push(ParsedRow {
            terms: vec![(1, 1.), (2, 1.)],
            rhs: 2f64.powi(54),
            is_equality: false,
        });
        assert!(scale.independent_units(&defs, &rows).unwrap().is_none());
    }

    #[test]
    fn a_large_limit_does_not_shrink_a_small_endpoint_or_coefficient() {
        let range = BoundScale::for_bounds([1e-12, 1e12].into_iter());
        assert_eq!(range.limit_unit([1e12], [1.]), 2f64.powi(-24));
        assert_eq!(range.limit_unit([1e12], [0., 0.25]), 2f64.powi(-22));
        assert_eq!(range.limit_unit([1e12], [2f64.powi(-24)]), 1.);
        assert_eq!(range.limit_unit([1e12], [3e-9]), 1.);
        assert_eq!(range.limit_unit([1e12, 1e-4], [1.]), 1.);
        // Exact powers of two preserve the unscaled prices and bounds.
        // Check the cutoffs on both sides, including mixed signs.
        for k in -32..=4 {
            let c = -2f64.powi(k);
            let unit = range.limit_unit([1e12], [0., c, 2.]);
            assert!(unit <= 1.);
            assert!(unit == 1. || (c * unit).abs() >= 2f64.powi(-24));
            assert_eq!(c * unit / unit, c);
            assert_eq!(1e12 * unit / unit, 1e12);
        }
        let ordinary = BoundScale::for_bounds([1., 1e12].into_iter());
        assert_eq!(ordinary.limit_unit([1e12], [1.]), 1.);
    }

    #[test]
    fn choose_a_single_safe_unit_for_all_bounds() {
        let mut regular = BoundScale::for_bounds([0., -1., f64::INFINITY].into_iter());
        assert_eq!(regular.exponent(), 0);
        assert!(regular.refine());
        assert_eq!(regular.exponent(), 20);
        assert!(!regular.refine());
        for (bounds, shift) in [
            ([1e-6, f64::NEG_INFINITY], 40),
            ([1e-12, 2_f64.powi(32)], 8),
            ([1e-12, 1e19], 0),
            ([0., 0.], 0),
        ] {
            let mut units = BoundScale::for_bounds(bounds.into_iter());
            assert_eq!(units.exponent(), shift);
            if shift == 8 {
                assert!(units.refine());
                assert_eq!(units.exponent(), 31);
                assert!(bounds[1] * 2f64.powi(units.exponent()) < 1e19);
            }
            assert!(!units.refine());
        }
    }
}
