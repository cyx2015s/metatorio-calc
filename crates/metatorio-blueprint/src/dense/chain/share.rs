//! A target can also feed another recipe. A priority tap can
//! consume every item before one reaches the export, even at tiny LP rates.
use super::{Candidate, EPS, Parts};
use crate::layout::pace;

pub(super) fn protect(c: &mut Candidate, parts: &Parts<'_>) {
    let Candidate {
        blueprint,
        layout,
        plan,
        ..
    } = c;
    for (key, target) in &plan.target_outputs {
        let Some(tap) = pace::recovery_tap(blueprint, layout, plan, parts.options, key) else {
            continue;
        };
        // A normal splitter is exact for equal demand. If clocks are
        // unavailable, both sides still get a share of the supply.
        let o = parts.options;
        let stacked = !tap.direct
            && [
                o.output_inserter_name.as_ref().unwrap_or(&o.inserter_name),
                &o.long_inserter_name,
            ]
            .iter()
            .any(|arm| parts.ports.arm_stack_limit(arm) > 1);
        if stacked
            || (tap.rate - target).abs() < EPS
            || pace::timing(parts.ports, parts.options, tap.rate).is_none()
        {
            blueprint.entities[tap.splitter].output_priority = None;
            continue;
        }
        // Queue the sorted feed, never the shared sorter or the
        // export. Excess from random drops can always leave the factory.
        let installed = tap.gates.into_iter().find_map(|gate| {
            pace::install(
                blueprint,
                layout,
                parts.ports,
                parts.options,
                key,
                tap.rate,
                gate,
            )
        });
        if installed.is_none() {
            blueprint.entities[tap.splitter].output_priority = None;
            continue;
        }
        blueprint
            .description
            .get_or_insert_default()
            .push_str(&format!(
                "\n{} internal feed paced at {}/s. Keep both arithmetic combinators powered.",
                key, tap.rate
            ));
    }
}

// Control accumulation when a rounded-up intermediate diverts a
// shared ingredient from a later consumer. Never stop an export.
pub(super) fn shared_buffer<'a>(
    plan: &crate::FactoryPlan,
    b: &'a super::BranchSpec,
) -> Option<(&'a str, u32)> {
    let [(key, _)] = b.item_outputs.as_slice() else {
        return None;
    };
    if b.is_direct_drop
        || !b.fluid_inputs.is_empty()
        || !b.fluid_outputs.is_empty()
        || plan
            .target_outputs
            .iter()
            .chain(&plan.overflow_items)
            .any(|p| p.0 == *key)
        || plan
            .branches
            .iter()
            .filter(|n| n.item_outputs.iter().any(|p| p.0 == *key))
            .count()
            != 1
        || plan
            .branches
            .iter()
            .filter(|n| n.item_inputs.iter().any(|p| p.0 == *key))
            .count()
            != 1
    {
        return None;
    }
    let shared = b.item_inputs.iter().any(|(k, _)| {
        !plan.external_items.iter().any(|p| p.0 == *k)
            && plan
                .branches
                .iter()
                .any(|other| other.index > b.index && other.item_inputs.iter().any(|p| p.0 == *k))
    });
    shared.then_some((key, u32::MAX))
}

// When a shared ingredient is scarce a rounded-up consumer may take
// several times its contract and starve later taps. Apply backpressure
// only to pure terminal products, never to a mixed or recirculating belt.
pub(super) fn distribute(c: &mut Candidate, parts: &Parts<'_>) {
    let Candidate {
        blueprint,
        layout,
        plan,
        ..
    } = c;
    let o = parts.options;
    if !o.pace_recovery
        || plan.target_outputs.len() < 2
        || o.belt_stack_size != 1
        || parts
            .ports
            .arm_stack_limit(o.output_inserter_name.as_ref().unwrap_or(&o.inserter_name))
            > 1
    {
        return;
    }
    let spec = o.effective_belt_spec();
    for (key, rate) in &plan.target_outputs {
        let Some(gate) = pace::local_gate(plan, layout, key) else {
            continue;
        };
        let Some(b) = plan
            .branches
            .iter()
            .find(|b| b.item_outputs.iter().any(|p| p.0 == *key))
        else {
            continue;
        };
        if b.exact_machines + EPS >= b.machine_count as f64
            || (b.item_outputs[0].1 - rate).abs() > EPS
            || !b.item_inputs.iter().any(|(k, use_rate)| {
                // Only an earlier pickup can steal from a later one. An
                // unconstrained output is preferable when even a fully
                // loaded row cannot exhaust the planned surplus.
                let extra = use_rate * (b.machine_count as f64 / b.exact_machines - 1.);
                let surplus = plan
                    .overflow_items
                    .iter()
                    .filter(|p| &p.0 == k)
                    .map(|p| p.1)
                    .sum::<f64>();
                // Intermediate splitters are balanced. The downstream
                // half can only fall short if later consumers need more
                // than this pickup and all the slack combined.
                let downstream = plan
                    .branches
                    .iter()
                    .filter(|p| p.index > b.index)
                    .flat_map(|p| &p.item_inputs)
                    .filter(|p| &p.0 == k)
                    .map(|p| p.1)
                    .sum::<f64>();
                extra > surplus + EPS
                    && downstream > use_rate + surplus + EPS
                    && !plan.external_items.iter().any(|p| &p.0 == k)
            })
            || !blueprint.entities.iter().any(|e| {
                e.name == spec.belt_name
                    && e.direction == Some(crate::schema::Direction::North.as_u8())
                    && (e.position.x.floor() as i32, e.position.y.floor() as i32) == gate
            })
        {
            continue;
        }
        if pace::install(blueprint, layout, parts.ports, o, key, *rate, gate).is_some() {
            blueprint
                .description
                .get_or_insert_default()
                .push_str(&format!(
                    "\n{key} output paced at {rate}/s. Keep both arithmetic combinators powered."
                ));
        }
    }
}
