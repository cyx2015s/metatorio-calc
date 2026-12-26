//! Internal changes of units are part of the frozen program. Preview, full
//! solve, delayed pricing and postsolve must agree on the same conversion.
use super::{Error, ItemIdent, LpSolver, Program};
use crate::numerics::scale_up;

fn reciprocal_binade(x: f64) -> f64 {
    2_f64.powi((-(x.log2().floor() as i32)).clamp(-1022, 1023))
}

// A nonzero bound gives a natural unit for its row. For a homogeneous
// balance use the largest rate. Columns equilibrate against these units.
fn row_unit(peak: f64, rhs: f64) -> f64 {
    if rhs != 0. {
        reciprocal_binade(rhs)
    } else if peak > 0. {
        reciprocal_binade(peak)
    } else {
        1.
    }
}

impl<I: ItemIdent, A: ItemIdent> Program<I, A> {
    // For y = s C^-1 x the solver sees D A C y = s D b and objective
    // k c' C y. All four changes of unit are positive powers of two.
    // Ordinary catalogs only need a linear scan to confirm identity scales.
    pub(super) fn choose_units(&mut self) -> Result<(), String> {
        let mut ranges = vec![(f64::INFINITY, 0_f64); self.rows.len()];
        let mut fine = false;
        for (n, &(i, a)) in self.solver_columns().terms.iter().enumerate() {
            if n.is_multiple_of(16384) {
                crate::control::check_cancelled()?;
            }
            let (min, max) = &mut ranges[i];
            *min = min.min(a.abs());
            *max = max.max(a.abs());
            fine |= f64::from(a as f32) != a;
        }
        let equilibrate = ranges
            .iter()
            .any(|&(lo, hi)| hi != 0. && (lo < 1. / 256. || hi > 256.));
        let mut row_units = vec![1.; self.rows.len()];
        if equilibrate {
            for (i, unit) in row_units.iter_mut().enumerate() {
                *unit = row_unit(ranges[i].1, self.solver_row(i).rhs().abs());
            }
            ranges.fill((f64::INFINITY, 0.));
            for j in 0..self.keys.len() {
                if j.is_multiple_of(4096) {
                    crate::control::check_cancelled()?;
                }
                let peak = self
                    .solver_columns()
                    .terms(j)
                    .iter()
                    .map(|&(i, a)| row_units[i] * a.abs())
                    .fold(0_f64, f64::max);
                let scale = if peak > 0. {
                    reciprocal_binade(peak)
                } else {
                    1.
                };
                self.column_scale.push(scale);
                for &(i, a) in self.solver_columns().terms(j) {
                    let rate = a.abs() * scale;
                    if !rate.is_finite() || rate == 0. {
                        return Err("activity column unit conversion out of range".into());
                    }
                    ranges[i].0 = ranges[i].0.min(rate);
                    ranges[i].1 = ranges[i].1.max(rate);
                }
            }
        }
        let (mut smallest, mut largest) = (f64::INFINITY, 0_f64);
        for (i, ((key, (min, max)), common)) in
            self.rows.keys().zip(ranges).zip(row_units).enumerate()
        {
            let rhs = self.solver_row(i).rhs().abs();
            let scale = common * scale_up(min * common, max.max(rhs) * common);
            if min * scale <= 1e-9 || max * scale >= 1e15 {
                self.float_warning = Some(format!(
                    "activity row {key:?} exceeds floating-point matrix range"
                ));
            }
            self.row_scale.push(scale);
            if rhs != 0. {
                smallest = smallest.min(scale * rhs);
                largest = largest.max(scale * rhs);
            }
        }
        // Keep a tiny demand from being satisfied by zero.
        // Do not make a large factory size one. Its requirements and limits
        // may differ by a single unit, or even a small fraction of one.
        self.quantity_scale = if largest == smallest && smallest > 1e6 {
            reciprocal_binade(largest)
        } else if largest > 1e17 {
            reciprocal_binade(largest) * 2_f64.powi(36)
        } else {
            (scale_up(smallest, largest) / 1024.).max(1.)
        };
        if smallest * self.quantity_scale < 1e-7 || largest * self.quantity_scale >= 1e20 {
            self.float_warning = Some("activity bounds exceed floating-point resolution".into());
        }
        let (mut min, mut max) = (f64::INFINITY, 0_f64);
        let mut negative = false;
        let mut fine_cost = false;
        for (i, c) in self.costs.iter().enumerate() {
            if i.is_multiple_of(4096) {
                crate::control::check_cancelled()?;
            }
            let cost = c.abs() * self.column_unit(i);
            if *c != 0. && (cost == 0. || !cost.is_finite()) {
                return Err("activity cost unit conversion out of range".into());
            }
            negative |= *c < 0.;
            fine_cost |= f64::from(cost as f32) != cost;
            if cost != 0. {
                min = min.min(cost);
                max = max.max(cost);
            }
        }
        // Signed costs can almost exactly cancel around a profitable cycle.
        // Leave resolution for the difference in the simplex objective.
        self.cost_scale = if negative && (fine_cost || fine) && max < 2_f64.powi(28) {
            (reciprocal_binade(max) * 2_f64.powi(28))
                .min(2_f64.powi(1023))
                .max(scale_up(min, max))
        } else if !negative && min.is_finite() && (min == max || min > 4096.) {
            // If every priced activity has the same unit price there is no
            // price spread to preserve. The conditioning of the optimization
            // should not depend on a choice between e.g. cents and dollars.
            reciprocal_binade(min)
        } else {
            scale_up(min, max)
        };
        if min * self.cost_scale < 1e-7 || max * self.cost_scale >= 1e15 {
            self.float_warning = Some("activity costs exceed floating-point resolution".into());
        }
        if !(largest * self.quantity_scale).is_finite() || !(max * self.cost_scale).is_finite() {
            return Err("activity unit conversion overflow".into());
        }
        Ok(())
    }

    pub(super) fn check_range(&self, solver: LpSolver) -> Result<(), Error> {
        if solver != LpSolver::Soplex
            && let Some(message) = &self.float_warning
        {
            return Err(Error::Str(message.clone()));
        }
        Ok(())
    }

    pub(super) fn column_unit(&self, i: usize) -> f64 {
        self.column_scale.get(i).copied().unwrap_or(1.)
    }

    pub(super) fn internal_cost(&self, i: usize) -> f64 {
        self.costs[i] * self.column_unit(i) * self.cost_scale
    }

    pub(super) fn rhs(&self, i: usize) -> f64 {
        self.solver_row(i).rhs() * self.row_scale[i] * self.quantity_scale
    }
}
