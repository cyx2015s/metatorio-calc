//! Collect the same signed physical events either into a compact solver
//! column or into separate delivery ports. Only the latter materializes
//! both maps. Item traffic is counted before any catalyst is cancelled.
use crate::{dual_var::DualVar, prim_var::Flow, process::FrozenProcess};

pub(crate) trait FlowSink {
    fn add(&mut self, key: DualVar, amount: f64);
    fn scale(&mut self, factor: f64);
}

impl FlowSink for Flow {
    #[inline]
    fn add(&mut self, key: DualVar, amount: f64) {
        if amount == 0.0 {
            return;
        }
        let new_amount = self.get(&key).copied().unwrap_or_default() + amount;
        if new_amount == 0.0 {
            self.shift_remove(&key);
        } else {
            self.insert(key, new_amount);
        }
    }

    fn scale(&mut self, factor: f64) {
        if factor != 1.0 {
            for amount in self.values_mut() {
                *amount *= factor;
            }
        }
    }
}

/// Both sinks can start with an already compiled operation. A stored net
/// coefficient alone is insufficient to reconstruct a returned ingredient.
pub(crate) trait ActivityFlow: FlowSink + Default {
    fn process(mode: &FrozenProcess) -> Self;
}

#[derive(Default)]
pub(crate) struct Balance {
    pub net: Flow,
    pub items_per_second: f64,
}

impl ActivityFlow for Balance {
    fn process(mode: &FrozenProcess) -> Self {
        Self {
            net: mode.net.clone(),
            items_per_second: mode.items_per_second,
        }
    }
}

impl FlowSink for Balance {
    #[inline]
    fn add(&mut self, key: DualVar, amount: f64) {
        if matches!(key, DualVar::Item(_)) {
            self.items_per_second += amount.abs();
        }
        self.net.add(key, amount);
    }

    fn scale(&mut self, factor: f64) {
        self.net.scale(factor);
        self.items_per_second *= factor.abs();
    }
}

impl ActivityFlow for [Flow; 2] {
    fn process(mode: &FrozenProcess) -> Self {
        let (mut inputs, mut outputs): (Flow, Flow) = mode
            .net
            .iter()
            .map(|(key, rate)| (key.clone(), *rate))
            .partition(|(_, rate)| *rate < 0.);
        for (key, input, output) in &mode.returns {
            inputs.insert(key.clone(), *input);
            outputs.insert(key.clone(), *output);
        }
        [inputs, outputs]
    }
}

impl FlowSink for [Flow; 2] {
    fn add(&mut self, key: DualVar, amount: f64) {
        self[usize::from(amount > 0.)].add(key, amount)
    }

    fn scale(&mut self, factor: f64) {
        self[0].scale(factor);
        self[1].scale(factor);
        if factor < 0. {
            self.swap(0, 1);
        }
    }
}
