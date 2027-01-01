//! Collect the same signed physical events for solving, previews or delivery.
//! Only delivery needs both complete maps of signed ports.
use crate::{
    dual_var::DualVar,
    prim_var::{AIndexMap, Flow},
    process::FrozenProcess,
};

pub(crate) trait FlowSink {
    fn add(&mut self, key: DualVar, amount: f64);
    /// Material entering or leaving the separate fuel interface. It
    /// participates normally in LP balance and gross item handling.
    #[inline]
    fn fuel(&mut self, key: DualVar, amount: f64) {
        self.add(key, amount);
    }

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

/// Each sink can start with an already compiled operation. A stored net
/// coefficient alone is insufficient to reconstruct a returned ingredient.
pub(crate) trait ActivityFlow: FlowSink + Default {
    fn process(mode: &FrozenProcess) -> Self;
    fn operating_point(mode: &FrozenProcess, leg: Option<(&DualVar, f64)>) -> Self {
        let mut flow = Self::process(mode);
        if let Some((key, rate)) = leg {
            flow.add(key.clone(), rate);
        }
        flow
    }
}

#[derive(Default)]
pub(crate) struct Balance {
    pub net: Flow,
    pub items_per_second: f64,
}

impl ActivityFlow for Balance {
    fn process(mode: &FrozenProcess) -> Self {
        Self {
            net: mode.net().clone(),
            items_per_second: mode.items_per_second,
        }
    }
}

impl FlowSink for Balance {
    #[inline]
    fn add(&mut self, key: DualVar, amount: f64) {
        if key.item_id().is_some() {
            self.items_per_second += amount.abs();
        }
        self.net.add(key, amount);
    }

    fn scale(&mut self, factor: f64) {
        self.net.scale(factor);
        self.items_per_second *= factor.abs();
    }
}

/// Editor-only column. Until a resource changes direction its net rate
/// is its entire gross rate. Never derive a small return by subtraction.
#[derive(Debug, Default)]
pub struct PreviewFlows {
    pub net: Flow,
    /// Only bidirectional resources, with `[negative input, positive output]`.
    pub returns: AIndexMap<DualVar, [f64; 2]>,
}

impl ActivityFlow for PreviewFlows {
    fn process(mode: &FrozenProcess) -> Self {
        Self {
            net: mode.net().clone(),
            returns: mode
                .returns()
                .iter()
                .map(|(key, input, output)| (key.clone(), [*input, *output]))
                .collect(),
        }
    }
}

impl FlowSink for PreviewFlows {
    fn add(&mut self, key: DualVar, amount: f64) {
        if amount == 0. {
            return;
        }
        if let Some(sides) = self.returns.get_mut(&key) {
            sides[usize::from(amount > 0.)] += amount;
        } else if let Some(&prior) = self.net.get(&key) {
            if prior < 0. && amount > 0. {
                self.returns.insert(key.clone(), [prior, amount]);
            } else if prior > 0. && amount < 0. {
                self.returns.insert(key.clone(), [amount, prior]);
            }
        }
        // Use the same event order, rounding, removal and reinsertion as Balance.
        self.net.add(key, amount);
    }

    fn scale(&mut self, factor: f64) {
        self.net.scale(factor);
        self.returns.retain(|_, sides| {
            sides[0] *= factor;
            sides[1] *= factor;
            if factor < 0. {
                sides.swap(0, 1);
            }
            sides[0] != 0. && sides[1] != 0.
        });
    }
}

/// Signed material events per unit activity. The working port and the
/// energy source can consume the very same fluid at the same temperature.
/// Only consumers that do not care about connections may combine them.
#[derive(Debug, Default)]
pub struct PhysicalFlows {
    /// Inputs, outputs, utilities and abstract energy, before assignment.
    pub working: [Flow; 2],
    /// Concrete fuel inlets and spent products, in event order.
    pub fuel: Vec<(DualVar, f64)>,
}

impl PhysicalFlows {
    pub fn into_combined(mut self) -> [Flow; 2] {
        for (key, rate) in self.fuel {
            self.working[usize::from(rate > 0.)].add(key, rate);
        }
        self.working
    }
}

impl ActivityFlow for PhysicalFlows {
    fn process(mode: &FrozenProcess) -> Self {
        let (mut inputs, mut outputs): (Flow, Flow) = mode
            .net()
            .iter()
            .map(|(key, rate)| (key.clone(), *rate))
            .partition(|(_, rate)| *rate < 0.);
        for (key, input, output) in &mode.returns {
            inputs.insert(key.clone(), *input);
            outputs.insert(key.clone(), *output);
        }
        Self {
            working: [inputs, outputs],
            fuel: Vec::new(),
        }
    }
}

impl FlowSink for PhysicalFlows {
    fn add(&mut self, key: DualVar, amount: f64) {
        self.working[usize::from(amount > 0.)].add(key, amount)
    }

    fn fuel(&mut self, key: DualVar, amount: f64) {
        if amount != 0. {
            self.fuel.push((key, amount));
        }
    }

    fn scale(&mut self, factor: f64) {
        self.working[0].scale(factor);
        self.working[1].scale(factor);
        if factor < 0. {
            self.working.swap(0, 1);
        }
        for (_, rate) in &mut self.fuel {
            *rate *= factor;
        }
    }
}
