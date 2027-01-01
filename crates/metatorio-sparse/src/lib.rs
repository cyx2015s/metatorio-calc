//! Stable insertion order for sparse observables, with no solver, game
//! or execution policy. Values keep their native physical units.
use indexmap::{IndexMap, IndexSet};

pub type AIndexMap<K, V> = IndexMap<K, V, ahash::RandomState>;
pub type AIndexSet<K> = IndexSet<K, ahash::RandomState>;

/// Sparse vector in a caller-defined coordinate system.
pub type Sparse<I> = AIndexMap<I, f64>;

/// A compensated sum with two inline parts. Most sparse products never need
/// more. If the compensation itself rounds, retain the lost bits in a growing
/// non-overlapping expansion. In particular, a third scale must survive even
/// when two much larger scales cancel independently.
#[derive(Debug, Clone, Default)]
pub struct CompensatedSum {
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

#[derive(Debug, Clone, Default)]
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

impl CompensatedSum {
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

impl std::iter::Sum<f64> for CompensatedSum {
    fn sum<T: Iterator<Item = f64>>(iter: T) -> Self {
        let mut sum = Self::default();
        for term in iter {
            sum.add(term);
        }
        sum
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn independent_large_cancellations_keep_the_small_delivery() {
        let energy = 2_f64.powi(140);
        let volume = 2_f64.powi(70);
        let delivery = 0.25;
        // No pair of floating point accumulators can represent all three scales.
        for terms in [
            [energy, volume, delivery, -volume, -energy],
            [volume, delivery, energy, -volume, -energy],
            [delivery, -volume, -energy, volume, energy],
        ] {
            assert_eq!(terms.into_iter().sum::<CompensatedSum>().value(), delivery);
        }
    }
}
