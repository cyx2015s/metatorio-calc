//! Precision policy for LP constraints and scaling.
pub(crate) use metatorio_sparse::CompensatedSum as Sum;

/// One signed observation and the total magnitude of its contributions.
/// Keep both while accumulating, whether reading a row or visiting columns.
#[derive(Clone, Default)]
pub(crate) struct Measure {
    sum: Sum,
    pub(crate) volume: f64,
}

impl Measure {
    #[inline]
    pub(crate) fn add(&mut self, term: f64) {
        self.sum.add(term);
        self.volume += term.abs();
    }

    pub(crate) fn value(&self) -> f64 {
        self.sum.value()
    }
}

/// Gross throughput earns roundoff, never a percentage of a large plant.
/// On nonzero orders also cap the allowance by the requested *net* amount:
/// even a billion units recirculating cannot pay for a missing 1e-10 order.
pub(crate) fn row_tolerance(rhs: f64, volume: f64) -> f64 {
    let roundoff = 32. * f64::EPSILON * volume;
    if rhs == 0. {
        1e-7 * volume.min(1.) + roundoff
    } else {
        (1e-7 + roundoff).min(1e-7 * rhs.abs())
    }
}

/// A tiny negative variable times a large coefficient is not usable
/// capacity. Compare both the raw solution and the plan clipped to physical
/// bounds. A large total earns a rounding allowance, not a percentage of it.
#[derive(Default)]
pub(crate) struct LimitValue {
    raw: Sum,
    physical: Measure,
}

impl LimitValue {
    pub(crate) fn add(&mut self, weight: f64, raw: f64, physical: f64) {
        self.raw.add(weight * raw);
        self.physical.add(weight * physical);
    }

    /// The positive, unscaled excess if an upper (+1) or lower (-1)
    /// bound could not be verified. The bound itself is in its native sign.
    pub(crate) fn excess(&self, bound: f64, direction: f64) -> Option<f64> {
        let raw = self.raw.value();
        let physical = self.physical.value();
        if !raw.is_finite() || !physical.is_finite() || !self.physical.volume.is_finite() {
            return Some(f64::INFINITY);
        }
        let excess = (direction * raw).max(direction * physical) - direction * bound;
        // An explicit zero cap is stricter than a circulation balance.
        let allowance = if bound == 0. {
            32. * f64::EPSILON * self.physical.volume
        } else {
            row_tolerance(bound, self.physical.volume)
        };
        (excess > allowance).then_some(excess)
    }
}

pub(crate) fn reciprocal_binade(x: f64) -> f64 {
    2_f64.powi((-(x.log2().floor() as i32)).clamp(-1022, 1023))
}

/// Only scale up. Scaling down a large row just because its coefficients
/// are large can erase a small but binding difference between two columns.
pub(crate) fn scale_up(smallest: f64, largest: f64) -> f64 {
    if smallest >= 1e-5 {
        return 1.;
    }
    let exponent = (-smallest.log2())
        .ceil()
        .min((1e12 / largest).log2().floor());
    2_f64.powi(exponent.clamp(0., 1023.) as i32)
}
