//! Internal production and consumption at the physical delivery boundaries.
//! Counts are for the whole test surface. A positive net balance at one
//! branch says nothing about stock another branch is able to reach.
use super::SuiteOptions;
use metatorio_blueprint::{FactoryPlan, FluidPortRegistry};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Sample {
    active_tick: u32,
    /// Cumulative pieces [produced, consumed], keyed by item@quality.
    counts: BTreeMap<String, [u64; 2]>,
}

fn signal(k: &str) -> (&str, &str) {
    k.split_once('@').unwrap_or((k, "normal"))
}

/// Observe only items made and used in the factory. Imports, drains,
/// startup material and spoilage are not covered by a two-counter balance.
pub(super) fn watched(plan: &FactoryPlan, ports: &FluidPortRegistry) -> Vec<String> {
    let mut exclude: BTreeSet<_> = plan
        .external_items
        .iter()
        .chain(&plan.target_outputs)
        .chain(&plan.terrain_demand_items)
        .chain(&plan.overflow_items)
        .map(|(k, _)| signal(k))
        .collect();
    for component in &plan.cold_start_loops {
        exclude.extend(component.seeds.iter().map(|s| signal(&s.item)));
    }
    let mut made = BTreeSet::new();
    let mut used = BTreeSet::new();
    for b in &plan.branches {
        made.extend(b.item_outputs.iter().map(|(k, _)| signal(k)));
        used.extend(b.item_inputs.iter().map(|(k, _)| signal(k)));
    }
    made.intersection(&used)
        .filter(|key| !exclude.contains(*key) && ports.spoil_ticks(key.0).is_none())
        .map(|(item, quality)| format!("{item}@{quality}"))
        .collect()
}

/// A falling balance is useful evidence, never a throughput verdict.
/// Reject only broken telemetry. A short last sample is still accounted for.
pub(super) fn validate(
    keys: &[String],
    trace: &[Sample],
    opt: &SuiteOptions,
) -> Result<(), &'static str> {
    if keys.is_empty() {
        return if trace.is_empty() {
            Ok(())
        } else {
            Err("unexpected intermediate counts")
        };
    }
    let windows = opt.sustain_ticks.div_ceil(opt.window_ticks);
    if trace.len() != 3 + windows as usize {
        return Err("missing intermediate counts");
    }
    let mut tick = opt.warmup_ticks;
    let end = tick + 2 * opt.window_ticks + opt.sustain_ticks;
    for (i, s) in trace.iter().enumerate() {
        if s.active_tick != tick || s.counts.len() != keys.len() {
            return Err("intermediate counts do not match measurement boundaries");
        }
        for k in keys {
            let Some([made, used]) = s.counts.get(k) else {
                return Err("missing intermediate item or quality");
            };
            if i > 0 {
                let prev = trace[i - 1].counts[k];
                if *made < prev[0] || *used < prev[1] {
                    return Err("non-monotone intermediate counters");
                }
            }
        }
        tick = tick.saturating_add(opt.window_ticks).min(end);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn consuming_a_buffer_is_allowed_but_counter_resets_are_not() {
        let opt = SuiteOptions {
            warmup_ticks: 7,
            window_ticks: 4,
            sustain_ticks: 6,
            ..Default::default()
        };
        let keys = ["part@rare".to_owned()];
        let mut rows = [
            (7, [20, 1]),
            (11, [22, 6]),
            (15, [23, 8]),
            (19, [23, 12]),
            (21, [24, 13]),
        ]
        .map(|(active_tick, count)| Sample {
            active_tick,
            counts: BTreeMap::from([(keys[0].clone(), count)]),
        });
        assert!(validate(&keys, &rows, &opt).is_ok());
        assert!(validate(&keys, &rows[..4], &opt).is_err());
        assert!(validate(&["part@normal".into()], &rows, &opt).is_err());
        assert!(validate(&[], &rows, &opt).is_err());
        assert!(validate(&[], &[], &opt).is_ok());
        rows[4].active_tick = 23;
        assert!(validate(&keys, &rows, &opt).is_err());
        rows[4].active_tick = 21;
        for reset in [[21, 17], [25, 10]] {
            rows[4].counts.insert(keys[0].clone(), reset);
            assert!(validate(&keys, &rows, &opt).is_err());
        }
        let opt = SuiteOptions {
            sustain_ticks: 0,
            ..opt
        };
        assert!(validate(&keys, &rows[..3], &opt).is_ok());
    }
}
