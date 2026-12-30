//! Numeric helpers for sparse observables and compiled activities.

/// A compensated sum with two inline parts. Most sparse products never need
/// more. If the compensation itself rounds, retain the lost bits in a growing
/// non-overlapping expansion. In particular, a third scale must survive even
/// when two much larger scales cancel independently.
#[derive(Clone, Default)]
pub struct Sum {
    main: f64,
    correction: f64,
    expansion: Option<Box<Expansion>>,
}

#[inline]
fn two_sum(a: f64, b: f64) -> (f64, f64) {
    let hi = a + b;
    let lo = if a.abs() >= b.abs() {
        (a - hi) + b
    } else {
        (b - hi) + a
    };
    (hi, lo)
}

#[derive(Clone, Default)]
struct Expansion {
    parts: Vec<f64>,
}

impl Expansion {
    fn grow(&mut self, mut x: f64) {
        // Store the nonzero residuals in increasing order of magnitude.
        let mut n = 0;
        for i in 0..self.parts.len() {
            let (hi, lo) = two_sum(x, self.parts[i]);
            if lo != 0. {
                self.parts[n] = lo;
                n += 1;
            }
            x = hi;
        }
        self.parts.truncate(n);
        self.parts.push(x);
    }

    fn rounded(&self) -> f64 {
        let mut parts = self.parts.iter().rev().copied();
        let mut x = parts.next().unwrap_or_default();
        while let Some(next) = parts.next() {
            let (hi, lo) = two_sum(x, next);
            x = hi;
            if lo != 0. {
                // On a midpoint the remaining, smaller components can tip
                // ties-to-even. Only adjust if doubling lo is exactly one ulp.
                if let Some(tail) = parts.next()
                    && tail.is_sign_positive() == lo.is_sign_positive()
                {
                    let step = lo * 2.;
                    let candidate = x + step;
                    if candidate - x == step {
                        x = candidate;
                    }
                }
                break;
            }
        }
        x
    }
}

impl Sum {
    #[inline]
    pub fn add(&mut self, x: f64) {
        if let Some(parts) = &mut self.expansion {
            return parts.grow(x);
        }
        let (hi, lo) = two_sum(self.main, x);
        self.main = hi;
        if lo != 0. {
            let (corr, lost) = two_sum(self.correction, lo);
            self.correction = corr;
            if lost != 0. {
                self.spill(lost);
            }
        }
    }

    #[cold]
    fn spill(&mut self, lost: f64) {
        let mut parts = Box::<Expansion>::default();
        parts.grow(lost);
        parts.grow(self.correction);
        parts.grow(self.main);
        self.expansion = Some(parts);
    }

    #[inline]
    pub fn value(&self) -> f64 {
        match &self.expansion {
            None => self.main + self.correction,
            Some(parts) => parts.rounded(),
        }
    }
}

impl std::iter::Sum<f64> for Sum {
    fn sum<T: Iterator<Item = f64>>(iter: T) -> Self {
        let mut sum = Self::default();
        for term in iter {
            sum.add(term);
        }
        sum
    }
}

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
