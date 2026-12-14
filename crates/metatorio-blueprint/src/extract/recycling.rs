//! Backpressure on *one* co-product can stop every other output of a recycler.
//! Preserve the LP rates. Where surplus is permitted, route occasional extra
//! production to low-priority exits and leave capacity for catching up.
use std::collections::{BTreeMap, BTreeSet};

use super::BranchSpec;
use crate::{FluidPortRegistry, LayoutOptions};

/// Consumption of an imported item fed exclusively to random recyclers.
/// Installed capacity assumes continuous work and ignores transport limits.
/// It is not a replacement for the solver's material balance.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RecoveryInput {
    pub item: String,
    pub planned_per_sec: f64,
    pub installed_per_sec: f64,
}

fn variable_recycler(b: &BranchSpec, ports: &FluidPortRegistry) -> bool {
    b.is_direct_drop
        && b.item_outputs.len() > 1
        && ports
            .recipe_output_stats(&b.recipe)
            .is_some_and(|s| s.var_per_craft > 1e-9)
}

impl super::BusPlan {
    /// Report the cost of using the spare recovery capacity. A nominal
    /// external flow may be a net figure when some of the same item
    /// is made locally. Do not label it as an independent import.
    pub fn recovery_inputs(&self, ports: &FluidPortRegistry) -> Vec<RecoveryInput> {
        let mut totals = BTreeMap::<&str, (f64, f64)>::new();
        let mut shared = BTreeSet::new();
        for b in &self.branches {
            shared.extend(b.item_outputs.iter().map(|(k, _)| k.as_str()));
            if !variable_recycler(b, ports) || b.exact_machines <= 0. || b.machine_count == 0 {
                shared.extend(b.item_inputs.iter().map(|(k, _)| k.as_str()));
                continue;
            }
            for (item, rate) in &b.item_inputs {
                let (planned, peak) = totals.entry(item).or_default();
                *planned += rate;
                *peak += rate * b.machine_count as f64 / b.exact_machines;
            }
        }
        self.external_items
            .iter()
            .filter_map(|(item, rate)| {
                let &(planned, peak) = totals.get(item.as_str())?;
                (!shared.contains(item.as_str())
                    && rate.is_finite()
                    && *rate > 0.
                    && peak.is_finite()
                    && (planned - rate).abs() <= rate.max(1.) * 1e-7)
                    .then(|| RecoveryInput {
                        item: item.clone(),
                        planned_per_sec: *rate,
                        installed_per_sec: peak,
                    })
            })
            .collect()
    }
}

pub(super) fn variable_products(
    branches: &[BranchSpec],
    ports: &FluidPortRegistry,
) -> BTreeSet<String> {
    branches
        .iter()
        .filter(|b| variable_recycler(b, ports))
        .flat_map(|b| b.item_outputs.iter().map(|(k, _)| k.clone()))
        .collect()
}

pub(super) fn reserve(
    branches: &mut [BranchSpec],
    variable: &BTreeSet<String>,
    external: &[String],
    belt_speed: f64,
    options: &LayoutOptions,
    unsplit: bool,
) {
    if variable.is_empty() {
        return;
    }
    for b in branches {
        // Buffer random co-products with physical capacity, never by
        // increasing the solved rates. On an external recovery feed aim
        // for one spare per eight busy machines. Limit spare capacity to
        // 20% above exact work and respect the unstacked chute even when
        // the rest of the line uses stack inserters.
        let drop = b.is_direct_drop
            && b.machine_count >= 5
            && b.item_outputs.len() > 1
            && b.item_outputs.iter().any(|(k, _)| variable.contains(k))
            && !b.item_inputs.is_empty()
            && b.item_inputs.iter().all(|(k, _)| external.contains(k));
        let buffer = !b.fluid_outputs.is_empty()
            && b.machine_count >= 3
            && b.item_inputs.iter().any(|(k, _)| variable.contains(k));
        let wanted = if drop {
            ((b.exact_machines * 1.125 - 1e-9).ceil() as usize)
                .min((b.exact_machines * 1.2 + 1e-9).floor() as usize)
        } else if buffer && b.exact_machines >= 0.85 * b.machine_count as f64 {
            b.machine_count + 1
        } else {
            continue;
        };
        if wanted <= b.machine_count {
            continue;
        }
        let scale = wanted as f64 / b.exact_machines;
        let output = b.item_outputs.iter().map(|(_, r)| r).sum::<f64>();
        let out_cap = crate::belt_lanes::lane_capacity(if drop {
            belt_speed / options.belt_stack_size.max(1) as f64
        } else {
            belt_speed
        });
        // For an unsplit producer the dense kernel sizes the parallel
        // lanes after this reserve. Its complete flow need not fit one belt.
        if (unsplit && drop)
            || output * scale <= out_cap + 1e-6
                && b.item_inputs.iter().all(|(k, r)| {
                    r * scale
                        <= crate::belt_lanes::bus_band_capacity(belt_speed, external.contains(k))
                            + 1e-6
                })
        {
            b.machine_count = wanted;
        }
    }
}

/// Stable topological ordering of the solid transport graph. Keep the
/// optimizer's ranking among ready rows. A cycle retains a feedback edge.
pub(super) fn upstream_first(branches: &[BranchSpec], ranking: Vec<usize>) -> Vec<usize> {
    let mut sources = BTreeMap::<&str, usize>::new();
    let mut consumers = BTreeMap::<&str, Vec<usize>>::new();
    for b in branches {
        for (k, _) in &b.item_outputs {
            *sources.entry(k).or_default() += 1;
        }
    }
    let mut pending = vec![0; ranking.len()];
    let mut ready = BTreeSet::new();
    let mut remaining = BTreeSet::new();
    for (rank, &i) in ranking.iter().enumerate() {
        remaining.insert(rank);
        let b = &branches[i];
        for (k, _) in &b.item_inputs {
            if sources.contains_key(k.as_str()) && !b.item_outputs.iter().any(|(out, _)| out == k) {
                pending[rank] += 1;
                consumers.entry(k).or_default().push(rank);
            }
        }
        if pending[rank] == 0 {
            ready.insert(rank);
        }
    }
    let mut order = Vec::with_capacity(ranking.len());
    while let Some(&first) = remaining.first() {
        let rank = ready.pop_first().unwrap_or(first);
        remaining.remove(&rank);
        let i = ranking[rank];
        order.push(i);
        for (k, _) in &branches[i].item_outputs {
            let n = sources.get_mut(k.as_str()).unwrap();
            *n -= 1;
            if *n == 0 {
                for &consumer in consumers.get(k.as_str()).into_iter().flatten() {
                    pending[consumer] -= 1;
                    if pending[consumer] == 0 && remaining.contains(&consumer) {
                        ready.insert(consumer);
                    }
                }
            }
        }
    }
    order
}

/// In a recovery line, the first stage can fill a long output belt or
/// an entire pipe with stock before the next user of the same input gets
/// any. Move single-output producers up to their first consumer. Do this
/// in reverse order so chains move together. Only move right, never past
/// an output dependency. Multi-output and feedback rows stay in place.
pub(super) fn shorten_buffers(branches: &[BranchSpec], order: &mut [usize]) {
    if !branches
        .iter()
        .any(|b| b.is_direct_drop && b.item_outputs.len() > 1)
        || branches.iter().any(|b| !b.catalyst_items.is_empty())
    {
        return;
    }
    // Rotations below change the current indices. Visit the original
    // producer order once, including producers moved by an earlier pass.
    let ranking = order.to_vec();
    for i in ranking.into_iter().rev() {
        let b = &branches[i];
        if b.is_direct_drop {
            continue;
        }
        let (key, fluid) = match (b.item_outputs.as_slice(), b.fluid_outputs.as_slice()) {
            ([(k, _)], []) => (k, false),
            ([], [(k, _)]) if !b.fluid_inputs.is_empty() => (k, true),
            _ => continue,
        };
        let after = order.iter().position(|&j| {
            let inputs = if fluid {
                &branches[j].fluid_inputs
            } else {
                &branches[j].item_inputs
            };
            inputs.iter().any(|(k, _)| k == key)
        });
        let Some(after) = after else {
            continue;
        };
        let before = order.iter().position(|&j| i == j).unwrap();
        if after > before + 1 {
            order[before..after].rotate_left(1);
        }
    }
}

/// A zero rate marks a contingent overflow with *no* scheduled loss.
/// Westbound feedback and user-requested exports keep their original routing.
pub(super) fn add_relief(
    branches: &[BranchSpec],
    variable: BTreeSet<String>,
    external: &BTreeMap<String, f64>,
    targets: &BTreeMap<String, f64>,
    overflow: &mut BTreeMap<String, f64>,
) {
    for k in variable {
        if external.contains_key(&k) || targets.contains_key(&k) || overflow.contains_key(&k) {
            continue;
        }
        let producer = branches
            .iter()
            .rposition(|b| b.item_outputs.iter().any(|(x, _)| x == &k));
        let consumer = branches
            .iter()
            .position(|b| b.item_inputs.iter().any(|(x, _)| x == &k));
        if matches!((producer,consumer),(Some(p),Some(c)) if p<c) {
            overflow.insert(k, 0.0);
        }
    }
}
