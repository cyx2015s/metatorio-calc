//! Inventory-controlled unloading. Each signal has exactly one owner.
//! A red stock count plus the green (1 - hand) bias becomes positive
//! precisely at a complete hand. A different owner sees a negative
//! signal even when the stock substantially exceeds the threshold.
use super::{LayoutOptions, parse_item_signal};
use crate::{FluidPortRegistry, extract::BranchSpec};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(crate) struct Sorter<'a> {
    pub arm: &'a str,
    pub hand: u32,
    pub buffer: Option<(&'a str, u32)>,
    pub loads: Vec<f64>,
    pub owners: BTreeMap<&'a str, usize>,
}

impl<'a> Sorter<'a> {
    /// Use actual item/quality signals, even when the recipe has a
    /// second result of the same item at a different quality.
    pub fn new(
        b: &'a BranchSpec,
        ports: &'a FluidPortRegistry,
        o: &'a LayoutOptions,
    ) -> Option<Self> {
        Self::plan(b, ports, o, false)
    }
    /// A hand blocking the actual chute reads the producer itself.
    /// This option must never quietly substitute an external buffer.
    pub fn hopper(
        b: &'a BranchSpec,
        ports: &'a FluidPortRegistry,
        o: &'a LayoutOptions,
    ) -> Option<Self> {
        Self::plan(b, ports, o, true)
    }
    fn plan(
        b: &'a BranchSpec,
        ports: &'a FluidPortRegistry,
        o: &'a LayoutOptions,
        hopper: bool,
    ) -> Option<Self> {
        if !b.is_direct_drop
            || b.item_outputs.is_empty()
            || b.item_outputs.len() > 100
            || o.belt_stack_size <= 1
        {
            return None;
        }
        let arm = o
            .output_inserter_name
            .as_deref()
            .unwrap_or(&o.inserter_name);
        let stack = b
            .item_outputs
            .iter()
            .map(|(k, _)| ports.hand_limit_for_item(k, None))
            .collect::<Option<Vec<_>>>()?
            .into_iter()
            .min()?;
        let hand = ports.controlled_hand(arm, o.tech_bonuses)?.min(stack);
        let hand = hand / o.belt_stack_size * o.belt_stack_size;
        if hand == 0
            || ports.arm_delivery_stack(arm, o.tech_bonuses, Some(hand)) < o.belt_stack_size
        {
            return None;
        }
        let n = b.item_outputs.len();
        let mixed_quality = ports.changes_quality(&b.machine_modules)
            || b.beacon
                .as_ref()
                .is_some_and(|t| ports.changes_quality(&t.modules_per_beacon))
            || b.item_outputs
                .iter()
                .any(|(k, _)| k.split_once('@').map_or("normal", |(_, q)| q) != b.recipe_quality);
        // A blocked result inventory is safe only if all outputs have
        // a slot and no new quality can interrupt the pending hand.
        let direct = !mixed_quality
            && ports
                .result_slots(&b.machine)
                .is_some_and(|slots| slots >= n)
            && b.item_inputs
                .iter()
                .all(|(k, _)| !b.item_outputs.iter().any(|(v, _)| v == k));
        let buffer = if !hopper && (n > 1 || !direct) {
            ports.buffer(n * 2).and_then(|name| {
                let slots = ports.buffer_slots(name)? / n;
                // Reserve a slot per signal for in-flight crafts.
                let stop = hand
                    .saturating_mul(4)
                    .min(stack.saturating_mul((slots - 1) as u32));
                (stop >= hand).then_some((name, stop))
            })
        } else {
            None
        };
        if buffer.is_none() && !direct {
            return None;
        }
        let count = if buffer.is_some() { n.min(3) } else { 1 };
        let (loads, mut owners) = Self::assign(b, count)?;
        if buffer.is_none() {
            // A machine also reports its ingredients. Never allow a
            // positive input signal to select a product.
            for (k, _) in &b.item_inputs {
                owners.insert(k.as_str(), usize::MAX);
            }
        }
        (owners.len() <= 100).then_some(Self {
            arm,
            hand,
            buffer,
            loads,
            owners,
        })
    }
    /// Place the heaviest remaining product on the least loaded arm.
    /// Each signal has only one owner even if the machine is buffered.
    fn assign(b: &'a BranchSpec, count: usize) -> Option<(Vec<f64>, BTreeMap<&'a str, usize>)> {
        let mut loads = vec![0.; count];
        let mut owners = BTreeMap::new();
        let mut outputs = b.item_outputs.iter().collect::<Vec<_>>();
        outputs.sort_by(|l, r| r.1.total_cmp(&l.1).then_with(|| l.0.cmp(&r.0)));
        for (k, r) in outputs {
            let (i, v) = loads
                .iter_mut()
                .enumerate()
                .min_by(|a, b| f64::total_cmp(a.1, b.1))?;
            *v += r;
            if owners.insert(k.as_str(), i).is_some() {
                return None;
            }
        }
        Some((loads, owners))
    }

    /// Return the proposed assignment and the least number of
    /// parallel receivers needed by its busiest hand. The physical
    /// belt limit is per lane and does not grow with the machine count.
    pub fn reduced(
        &self,
        b: &'a BranchSpec,
        ports: &FluidPortRegistry,
        o: &LayoutOptions,
        count: usize,
        duty: f64,
    ) -> Option<(Self, usize)> {
        if count == 0 || count >= self.loads.len() || self.buffer.is_none() {
            return None;
        }
        let speed = o.effective_belt_spec().items_per_sec;
        let arm = ports.stacked_arm_rate(
            self.arm,
            o.tech_bonuses,
            Some(self.hand),
            o.belt_stack_size,
            speed,
        ) * duty;
        let (loads, owners) = Self::assign(b, count)?;
        if !arm.is_finite()
            || arm <= 0.
            || !speed.is_finite()
            || loads
                .iter()
                .any(|&v| !v.is_finite() || v < 0. || v > speed * 0.46)
        {
            return None;
        }
        let busiest = loads.iter().copied().fold(0., f64::max);
        let receivers = (busiest / arm).ceil().max(1.) as usize;
        Some((
            Self {
                loads,
                owners,
                ..*self
            },
            receivers,
        ))
    }

    pub fn resize(
        &mut self,
        b: &'a BranchSpec,
        ports: &FluidPortRegistry,
        o: &LayoutOptions,
        count: usize,
        duty: f64,
    ) -> bool {
        if let Some((new, required)) = self.reduced(b, ports, o, count, duty)
            && required <= b.machine_count
        {
            *self = new;
            true
        } else {
            false
        }
    }
    pub fn selector(&self, i: usize) -> Value {
        let filters: Vec<_> = self
            .owners
            .iter()
            .enumerate()
            .map(|(j, (k, &owner))| {
                let signal = parse_item_signal(k);
                let count = if i == owner {
                    1 - self.hand as i32
                } else {
                    -i32::MAX
                };
                json!({
                    "index": j + 1,
                    "name": signal.name,
                    "quality": signal.quality.as_deref().unwrap_or("normal"),
                    "comparator": "=",
                    "count": count
                })
            })
            .collect();
        json!({"sections":{"sections":[{"index":1,"filters":filters}]}})
    }
}

pub(crate) fn stock_limit(stop: u32) -> Value {
    json!({
        "circuit_enabled": true,
        "circuit_condition": {
            "first_signal": {"type": "virtual", "name": "signal-everything"},
            "comparator": "<",
            "constant": stop
        }
    })
}
