//! Validate simplex optima in the submitted units, before handing them to
//! general LP callers. Compiled activities have a stronger native check
//! that also verifies reduced costs and the dual gap.
use super::{ParsedRow, ResolutionError, VariableDefinition};

/// An absolute tolerance alone can buy 2^-24 units of B for free. At a
/// unit price of 2^26 that changes the optimum by four. A dormant input
/// can even have a zero row dual at the incorrect solution.
struct Costs<'a> {
    objective: &'a [(usize, f64)],
    total: f64,
    dense: Option<Vec<f64>>,
    degree: Option<Vec<u8>>,
}

impl Costs<'_> {
    fn coefficient(&mut self, index: usize, n: usize) -> f64 {
        if let Some(&(i, c)) = self.objective.get(index)
            && i == index
        {
            return c;
        }
        // Usually in column order. Only a sparse/reordered objective
        // and a nonzero residual need an extra allocation.
        self.dense.get_or_insert_with(|| {
            let mut prices = vec![0.; n];
            for &(i, c) in self.objective {
                prices[i] = c;
            }
            prices
        })[index]
    }

    /// Is a missing payment plausible? This is a conservative trigger
    /// for a new solve or a numerical diagnostic, not a correction to c.
    /// A cheap, independent column can always cover the residual locally.
    fn at_risk(
        &mut self,
        defs: &[VariableDefinition],
        rows: &[ParsedRow],
        row: &ParsedRow,
        residual: f64,
        gross: f64,
        amount: &impl Fn(usize) -> f64,
    ) -> Result<bool, ResolutionError> {
        let can_pay = |i: usize, a: f64| {
            a != 0.
                && a.is_sign_positive() != residual.is_sign_positive()
                && defs[i].get_min() == 0.
                && defs[i].get_max().is_infinite()
                && amount(i) <= 0.
        };
        let mut expensive = false;
        let mut cheap = false;
        for &(i, a) in &row.terms {
            if !can_pay(i, a) {
                continue;
            }
            let price = self.coefficient(i, defs.len());
            if price > 0. && material(residual.abs(), a.abs(), price, self.total) {
                expensive = true;
            } else {
                cheap = true;
            }
        }
        if !expensive || !cheap {
            return Ok(expensive);
        }
        if self.degree.is_none() {
            let mut degree = vec![0u8; defs.len()];
            for (index, r) in rows.iter().enumerate() {
                if index.is_multiple_of(4096) {
                    crate::control::check_cancelled().map_err(ResolutionError::Str)?;
                }
                for &(i, a) in &r.terms {
                    if a != 0. {
                        degree[i] = degree[i].saturating_add(1);
                    }
                }
            }
            self.degree = Some(degree);
        }
        let mut direct = false;
        for &(i, a) in &row.terms {
            if !can_pay(i, a) || self.degree.as_ref().unwrap()[i] != 1 {
                continue;
            }
            let price = self.coefficient(i, defs.len()).abs();
            if !material(residual.abs(), a.abs(), price, self.total) {
                return Ok(false);
            }
            direct = true;
        }
        // Mixed prices on coupled activities are only a warning signal.
        // A minute byproduct can make the highest price per unit enormous
        // even if hundreds of other producers can provide it. Below dot
        // product roundoff it cannot identify a missing payment. Retain
        // the stronger check for a direct source or a sole costly option.
        Ok(direct || residual.abs() > 64. * f64::EPSILON * gross)
    }
}

// Compare |residual / a| * price against a share of the whole objective.
// Use exponents only if the direct products overflow or underflow.
fn material(delta: f64, a: f64, price: f64, total: f64) -> bool {
    if price == 0. || delta == 0. {
        return false;
    }
    let l = delta * price;
    let r = 1e-7 * total * a;
    if l.is_normal() && r.is_normal() {
        l > r
    } else {
        delta.log2() + price.log2() > a.log2() + total.log2() + 1e-7_f64.log2()
    }
}

/// Check in submitted units before accepting an optimum. In a recipe
/// network a machine at -1e-12 can supply an entire ingredient chain.
/// Check both the returned point and the physical loads. A successful
/// check reports whether any variable was outside its nominal bounds.
fn verify(
    defs: &[VariableDefinition],
    rows: &[ParsedRow],
    values: &[f64],
    units: Option<&[f64]>,
    objective: &[(usize, f64)],
) -> Result<bool, ResolutionError> {
    use crate::numerics::Sum;
    let amount = |i: usize| values[i] * units.map_or(1., |u| u[i]);
    let mut outside = false;
    for (i, d) in defs.iter().enumerate() {
        let x = amount(i);
        if !x.is_finite() {
            return Err(ResolutionError::Other("non-finite LP column"));
        }
        if x < d.get_min() || x > d.get_max() {
            outside = true;
            let bound = x.max(d.get_min()).min(d.get_max());
            let allowed = if bound == 0. {
                1e-7
            } else {
                1e-7 * bound.abs().min(1.)
            };
            if (x - bound).abs() > allowed {
                return Err(ResolutionError::Str(format!(
                    "无法确认 LP 变量 {i} 的原始界限，值 {x}，界限 {bound}"
                )));
            }
        }
    }
    let mut costs = Costs {
        objective,
        total: 0.,
        dense: None,
        degree: None,
    };
    let mut clipped = 0.;
    for &(i, c) in objective {
        let x = amount(i);
        costs.total += (x * c).abs();
        if outside {
            clipped += ((x - x.max(defs[i].get_min()).min(defs[i].get_max())) * c).abs();
        }
    }
    if !costs.total.is_finite() || !clipped.is_finite() || clipped > 1e-7 * costs.total {
        return Err(ResolutionError::Other("LP 变量越界影响目标成本或成本溢出"));
    }
    for (index, row) in rows.iter().enumerate() {
        if index.is_multiple_of(4096) {
            crate::control::check_cancelled().map_err(ResolutionError::Str)?;
        }
        let mut raw = Sum::default();
        let mut physical = Sum::default();
        let mut gross = row.rhs.abs();
        for &(i, coefficient) in &row.terms {
            let x = amount(i);
            if !outside {
                if x != 0. {
                    let term = coefficient * x;
                    raw.add(term);
                    gross += term.abs();
                }
            } else {
                let q = x.max(defs[i].get_min()).min(defs[i].get_max());
                raw.add(coefficient * x);
                physical.add(coefficient * q);
                gross += (coefficient * q).abs();
            }
        }
        let excess = |v: f64| {
            if !v.is_finite() {
                return f64::INFINITY;
            }
            let residual = v - row.rhs;
            if row.is_equality {
                residual.abs()
            } else {
                residual.max(0.)
            }
        };
        let mut gap = excess(raw.value());
        if outside {
            gap = gap.max(excess(physical.value()));
        }
        // A small row gets a relative test. Do not grant a large row
        // 1e-7 of its throughput. Its extra allowance is roundoff only.
        let mut tolerance = 1e-7 * gross.min(1.) + 64. * f64::EPSILON * gross;
        if row.rhs != 0. {
            // A huge recirculating volume cannot pay for a missing net
            // demand. Even a perfect-looking relative balance at 1e9/s
            // could round an explicit A - B = 1e-9 entirely to zero.
            tolerance = tolerance.min(1e-7 * row.rhs.abs());
        }
        if !gross.is_finite() || !gap.is_finite() || gap > tolerance {
            return Err(ResolutionError::Str(format!(
                "无法确认 LP 约束 {index} 的原始可行性，残差 {gap}，总量 {gross}"
            )));
        }
        let residual = if outside {
            physical.value()
        } else {
            raw.value()
        } - row.rhs;
        if (row.is_equality && residual != 0. || residual > 0.)
            && !objective.is_empty()
            && costs.at_risk(defs, rows, row, residual, gross, &amount)?
        {
            return Err(ResolutionError::Str(format!(
                "LP 约束 {index} 的微小残差 {residual} 可能漏计付费供给"
            )));
        }
    }
    Ok(outside)
}

/// The support of a plan becomes editable document rows. A negative
/// roundoff speck on a nonnegative column must not create a new producer.
/// A passing solution can only lose negative noise, never a positive load.
pub(super) fn certify(
    defs: &[VariableDefinition],
    rows: &[ParsedRow],
    values: &mut Vec<f64>,
    units: Option<&[f64]>,
    objective: &[(usize, f64)],
) -> Result<(), ResolutionError> {
    let result = verify(defs, rows, values, units, objective);
    let thresholds: &[_] = match result {
        Ok(false) => return Ok(()),
        Ok(true) => &[0.],
        Err(_) => &[0., 1e-10, 1e-7],
    };
    if let Some(candidate) = degenerate_vertex(defs, rows, objective, values, units, thresholds) {
        *values = candidate;
        Ok(())
    } else {
        result.map(|_| ())
    }
}

/// At a degenerate vertex, postsolve can report a group of almost-zero
/// activities that only supply one another, with no feasible balance inside
/// that group. Only if the returned witness failed, test the zero face
/// of those columns. Limit the absolute objective contributions removed
/// to 1e-11 of gross cost, preserve explicit targets to roundoff,
/// and *all* original balances and bounds are tested again. Never prune a
/// passing point: sub-picounit loads can be essential to a real supply chain.
fn degenerate_vertex(
    defs: &[VariableDefinition],
    rows: &[ParsedRow],
    objective: &[(usize, f64)],
    values: &[f64],
    units: Option<&[f64]>,
    thresholds: &[f64],
) -> Option<Vec<f64>> {
    // Test nested faces in order: negative roundoff only, then the
    // tighter and ordinary HiGHS feasibility tolerances. A genuine small
    // producer must survive if setting it to zero breaks any balance.
    thresholds.iter().copied().find_map(|ceiling| {
        let mut candidate = values.to_vec();
        let unit = |i: usize| units.map_or(1., |u| u[i]);
        let mut changed = false;
        for (i, x) in candidate.iter_mut().enumerate() {
            if *x != 0. && *x <= ceiling && *x >= -1e-7 && defs[i].get_min() == 0. {
                changed = true;
                *x = 0.;
            }
        }
        if !changed {
            return None;
        }
        let preserved = |terms: &[(usize, f64)], rhs: f64| {
            let mut magnitude = rhs.abs();
            let mut delta = 0.;
            for &(i, c) in terms {
                let term = (values[i] * unit(i) * c).abs();
                magnitude += term;
                if values[i] != candidate[i] {
                    delta += term;
                }
            }
            magnitude.is_finite()
                && delta <= (if rhs == 0. { 1e-11 } else { 64. * f64::EPSILON }) * magnitude
        };
        if !preserved(objective, 0.)
            || rows
                .iter()
                .any(|r| r.rhs != 0. && !preserved(&r.terms, r.rhs))
        {
            return None;
        }
        verify(defs, rows, &candidate, units, objective).ok()?;
        Some(candidate)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negative_roundoff_is_not_a_producer_and_valid_positive_amounts_are_kept() {
        use crate::lp_model::variable;
        let defs = [variable().min(0.), variable().min(0.), variable().min(0.)];
        let rows = [ParsedRow {
            is_equality: true,
            terms: vec![(0, 1.), (1, 1.)],
            rhs: 1.,
        }];
        let mut values = vec![1., -f64::EPSILON, 1e-25];
        let prices = [(0, 1.), (1, 1.)];
        certify(&defs, &rows, &mut values, None, &prices).unwrap();
        assert_eq!(values, [1., 0., 1e-25]);
    }

    // Reduced from a six-site full enumeration. Removing just the negative
    // entries leaves an unsupported positive branch. Removing everything
    // under 1e-7 instead erases a genuine (small) target.
    #[test]
    fn a_real_trace_load_survives_removing_a_spurious_branch() {
        use crate::lp_model::variable;
        let defs = vec![variable().min(0.); 4];
        let rows = [
            ParsedRow {
                is_equality: true,
                terms: vec![(0, 1.)],
                rhs: 1.,
            },
            ParsedRow {
                is_equality: true,
                terms: vec![(1, 1.)],
                rhs: 3e-9,
            },
            ParsedRow {
                is_equality: false,
                terms: vec![(2, 1.)],
                rhs: 0.,
            },
            ParsedRow {
                is_equality: true,
                terms: vec![(3, 1.)],
                rhs: 0.,
            },
        ];
        let point = [1., 3e-9, f64::EPSILON, -2e-17];
        let objective = [(0, 1.), (1, 1.), (2, 1.), (3, 1.)];
        assert!(verify(&defs, &rows, &point, None, &objective).is_err());
        let mut repaired = point.to_vec();
        certify(&defs, &rows, &mut repaired, None, &objective).unwrap();
        assert_eq!(repaired, [1., 3e-9, 0., 0.]);
    }

    #[test]
    fn a_byproduct_ratio_is_not_a_price_for_a_roundoff_residual() {
        use crate::lp_model::variable;
        let defs = vec![variable().min(0.); 4];
        let rows = [
            ParsedRow {
                is_equality: true,
                terms: vec![(0, 1.), (1, -1.), (2, -5.58e-19), (3, -135.)],
                rhs: 0.,
            },
            ParsedRow {
                is_equality: true,
                terms: vec![(2, 1.), (3, -1.)],
                rhs: 0.,
            },
        ];
        let prices = [(0, 1.), (2, 25.), (3, 2.)];
        let check = |gap| verify(&defs, &rows, &[1., 1. - gap, 0., 0.], None, &prices);
        assert!(check(f64::EPSILON).is_ok());
        assert!(check(1e-10).is_err());
    }

    #[test]
    fn an_empty_degenerate_branch_needs_a_complete_physical_witness() {
        use crate::lp_model::variable;
        let defs = [variable().min(0.), variable().min(0.), variable().min(0.)];
        let mut rows = [
            ParsedRow {
                is_equality: true,
                terms: vec![(0, 1.)],
                rhs: 1.,
            },
            ParsedRow {
                is_equality: false,
                terms: vec![(1, 1.), (2, -1.)],
                rhs: 0.,
            },
        ];
        let original = [1., 1e-12, 4e-13];
        let prices = [(0, 1.), (1, 1.), (2, 1.)];
        assert!(verify(&defs, &rows, &original, None, &prices).is_err());
        let trial = |rows: &[ParsedRow], objective: &[(usize, f64)]| {
            let mut point = original.to_vec();
            certify(&defs, rows, &mut point, None, objective)
                .ok()
                .map(|_| point)
        };
        let candidate = trial(&rows, &prices).unwrap();
        assert_eq!(candidate, [1., 0., 0.]);
        // A real expense, an explicit tiny target, or even a zero-RHS
        // balance that still needs a trace amount all veto the repair.
        assert!(trial(&rows, &[(0, 1.), (1, 1e12)]).is_none());
        rows[0].terms = vec![(1, 1.)];
        rows[0].rhs = 1e-12;
        assert!(trial(&rows, &prices).is_none());
        rows[0].terms = vec![(0, 1e-12), (1, -1.)];
        rows[0].rhs = 0.;
        assert!(trial(&rows, &prices).is_none());
    }

    #[test]
    fn a_local_cheap_alternative_can_always_fill_a_tiny_gap() {
        use crate::lp_model::variable;
        let defs = [variable().min(0.), variable().min(0.), variable().min(0.)];
        let mut rows = vec![ParsedRow {
            is_equality: true,
            terms: vec![(0, 1.), (1, 1.), (2, 1.)],
            rhs: 1.,
        }];
        let prices = [(2, 1.), (0, 1.), (1, 2f64.powi(42))];
        let values = [1. - 2f64.powi(-50), 0., 0.];
        assert!(verify(&defs, &rows, &values, None, &prices).is_ok());
        // If using it would steal material from another constraint, it
        // cannot certify a locally cheap correction.
        rows.push(ParsedRow {
            is_equality: true,
            terms: vec![(2, 1.)],
            rhs: 0.,
        });
        assert!(verify(&defs, &rows, &values, None, &prices).is_err());
        assert!(verify(&defs, &[], &[1., -1e-10, 0.], None, &prices).is_err());
        assert!(!material(1e-300, 1e-100, 1e-100, 1e-180));
        assert!(material(1e250, 1e150, 1e250, 1e180));
    }

    #[test]
    fn missing_input_and_cancelling_demand_do_not_pass_as_roundoff() {
        use crate::lp_model::variable;
        let defs = [variable().min(0.), variable().min(0.)];
        let mut row = ParsedRow {
            is_equality: false,
            terms: vec![(0, -100.), (1, 1.)],
            rhs: 0.,
        };
        let test =
            |row: &ParsedRow, x: [f64; 2]| verify(&defs, std::slice::from_ref(row), &x, None, &[]);
        assert!(test(&row, [-1e-12, 1e-10]).is_err());
        assert!(test(&row, [1e-12, 1e-10]).is_ok());
        row.is_equality = true;
        row.terms = vec![(0, 1.), (1, -1.)];
        row.rhs = 1e-9;
        assert!(test(&row, [1e9, 1e9]).is_err());
        row.rhs = 2_f64.powi(-20);
        assert!(test(&row, [1e9, 1e9 - row.rhs]).is_ok());
    }
}
