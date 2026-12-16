//! Separate a consumer from cracking when both draw the same co-product.
//! On a common manifold, the faster conversion can take nearly all the
//! input until hundreds of pipes downstream of the cracker fill up.
use super::FactoryPlan;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct Intakes(BTreeMap<String, usize>);

impl Intakes {
    pub(super) fn new(plan: &FactoryPlan, capacity: Option<f64>) -> Self {
        let mut out = Self::default();
        let Some(limit) = capacity else { return out };
        let mut related = BTreeMap::<&str, BTreeSet<&str>>::new();
        for b in &plan.branches {
            if b.fluid_outputs.len() < 2 {
                continue;
            }
            for (fluid, _) in &b.fluid_outputs {
                related.entry(fluid).or_default().extend(
                    b.fluid_outputs
                        .iter()
                        .filter(|(name, r)| name != fluid && *r > 0.)
                        .map(|(name, _)| name.as_str()),
                );
            }
        }
        for (fluid, others) in related {
            if plan.external_fluids.iter().any(|(key, _)| key == fluid) {
                continue;
            }
            let mut converts = false;
            let mut sinks = Vec::new();
            for b in &plan.branches {
                let Some((_, r)) = b
                    .fluid_inputs
                    .iter()
                    .find(|(key, r)| key == fluid && *r > 0.)
                else {
                    continue;
                };
                if b.item_outputs.is_empty()
                    && !b.fluid_outputs.is_empty()
                    && b.fluid_outputs
                        .iter()
                        .all(|(key, _)| others.contains(key.as_str()))
                {
                    converts = true;
                } else {
                    sinks.push((b, *r));
                }
            }
            // A single priority sink, with downstream backpressure. Never
            // put several competing pumps on a constrained inlet.
            if converts
                && let [(b, r)] = sinks.as_slice()
                && *r <= limit
                && b.item_outputs.is_empty()
                && !b.fluid_outputs.is_empty()
                && b.fluid_outputs.iter().all(|(out, _)| {
                    out != fluid
                        && plan
                            .branches
                            .iter()
                            .any(|d| d.fluid_inputs.iter().any(|(k, _)| k == out))
                        && !plan.overflow_fluids.iter().any(|(k, _)| k == out)
                        && !plan
                            .target_outputs
                            .iter()
                            .any(|(k, _)| k.strip_prefix("fluid:") == Some(out.as_str()))
                })
                && plan.fluid_outlets().contains_key(fluid)
            {
                out.0.insert(fluid.to_owned(), b.index);
            }
        }
        out
    }

    /// Only throttle the competing converter. The chosen sink may
    /// always take the last batch, even before its pump is placed.
    pub(super) fn competing_input<'a>(
        &self,
        plan: &'a FactoryPlan,
        index: usize,
    ) -> Option<&'a str> {
        let b = &plan.branches[index];
        b.fluid_inputs.iter().find_map(|(key, rate)| {
            (*rate > 0. && self.0.get(key).is_some_and(|&priority| priority != index))
                .then_some(key.as_str())
        })
    }
}
