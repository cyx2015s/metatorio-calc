//! A tiny rounding artefact in quality creates a *different product*, not
//! just a slightly different throughput. In Space Age, three +0.025 modules
//! and three -0.025 modules used to produce a rare-output coefficient in
//! the same column as a multi-megawatt electricity input.

use metatorio_data::types::Effect;

// Factorio prototype-api 2.1.22, EffectValue. A scaled module, script bonus
// or tower contribution need not be on this grid. Test an exact round trip,
// never truncate to the prototype precision or apply a zero tolerance.
const UNIT: f64 = 10_000.;

fn ticks(x: f64) -> Option<i64> {
    if x.abs() > 1000. {
        return None;
    }
    let t = (x * UNIT).round() as i64;
    (t as f64 / UNIT == x).then_some(t)
}

/// Combine identical tower sockets *before* applying the tower's fractional
/// distribution and profile. Preserve the old order for all other fields.
pub(super) fn repeated(effect: Effect, count: usize) -> Effect {
    let mut total = effect * count as f64;
    if effect.quality != 0.
        && let Some(q) = ticks(effect.quality)
        && let Ok(n) = i64::try_from(count)
        && let Some(t) = q.checked_mul(n)
    {
        total.quality = t as f64 / UNIT;
    }
    total
}

/// Ordered module and beacon contributions, before receiver restrictions.
/// Quality uses exact prototype units plus a compensated floating remainder.
/// Keep the two parts separate across slots, beacons and the base bonus.
#[derive(Debug, Default, Clone, Copy)]
pub struct ModuleEffects {
    raw: Effect,
    ticks: i64,
    correction: f64,
}

/// Two prefixes with the same key admit identical subsequent calculations.
/// Equality of the *rounded total* is insufficient for this purpose.
#[derive(Debug, PartialEq, Eq, Hash, Clone, Copy)]
pub struct ModuleEffectKey([u64; 7]);

impl ModuleEffects {
    pub fn key(self) -> ModuleEffectKey {
        ModuleEffectKey([
            self.raw.speed.to_bits(),
            self.raw.consumption.to_bits(),
            self.raw.productivity.to_bits(),
            self.raw.pollution.to_bits(),
            self.raw.quality.to_bits(),
            self.ticks as u64,
            self.correction.to_bits(),
        ])
    }

    pub fn total(self) -> Effect {
        let mut result = self.raw;
        result.quality = (self.ticks as f64 / UNIT + result.quality) + self.correction;
        result
    }
}

impl From<Effect> for ModuleEffects {
    fn from(effect: Effect) -> Self {
        Self::default() + effect
    }
}

impl std::ops::Add<Effect> for ModuleEffects {
    type Output = Self;

    fn add(mut self, mut effect: Effect) -> Self {
        if effect.quality != 0.
            && let Some(q) = ticks(effect.quality)
            && let Some(t) = self.ticks.checked_add(q)
        {
            self.ticks = t;
            effect.quality = 0.;
        }
        let a = self.raw.quality;
        self.raw = self.raw + effect;
        let b = effect.quality;
        if b != 0. {
            let sum = self.raw.quality;
            self.correction += if a.abs() >= b.abs() {
                (a - sum) + b
            } else {
                (b - sum) + a
            };
        }
        self
    }
}
