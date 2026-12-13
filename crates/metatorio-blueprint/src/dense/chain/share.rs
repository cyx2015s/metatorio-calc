//! A target can also feed another direct-drop recipe. A priority tap can
//! consume every item before one reaches the export, even at tiny LP rates.
use super::{Candidate, EPS, Parts, Result};
use crate::layout::pace;

pub(super) fn protect(c: &mut Candidate, parts: &Parts<'_>) -> Result<()> {
    let Candidate {
        blueprint,
        layout,
        plan,
    } = c;
    for (key, target) in &plan.target_outputs {
        let Some(tap) = pace::recovery_tap(blueprint, layout, plan, parts.options, key) else {
            continue;
        };
        // A normal splitter is exact for equal demand. If clocks are
        // unavailable, both sides still get a share of the supply.
        if (tap.rate - target).abs() < EPS
            || layout.paced_output.is_some()
            || pace::timing(parts.ports, parts.options, tap.rate).is_none()
        {
            blueprint.entities[tap.splitter].output_priority = None;
            continue;
        }
        // Queue the sorted recovery feed, never the shared sorter or the
        // export. Excess from random drops can always leave the factory.
        let gate = tap
            .gate
            .ok_or_else(|| format!("{key} 回收支路缺少限速直带"))?;
        pace::install(
            blueprint,
            layout,
            parts.ports,
            parts.options,
            key,
            tap.rate,
            gate,
        )
        .ok_or_else(|| format!("{key} 回收支路缺少限速电路空间"))?;
        blueprint
            .description
            .get_or_insert_default()
            .push_str(&format!(
                "\n{} recovery feed paced at {}/s. Keep both arithmetic combinators powered.",
                key, tap.rate
            ));
    }
    Ok(())
}

// Control accumulation when a rounded-up intermediate diverts a
// shared ingredient from a later consumer. Never stop an export.
pub(super) fn shared_buffer<'a>(
    plan: &crate::BusPlan,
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
