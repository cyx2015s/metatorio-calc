//! Count the actual transfers for slow, unambiguous single-arm contacts.
//! A stopped belt beside a machine still has several free item slots. For
//! expensive batches those slots can represent hours of upstream work.
use super::{
    BlueprintEntity, Direction, FactoryPlan, LayoutReport, Quotas, SCALE, allowance, json,
    parse_item_signal,
};
use std::collections::BTreeMap;

pub(super) fn gate(key: &str, rate: f64, intake: bool) -> serde_json::Value {
    let slack = if intake { SCALE } else { SCALE / 10 };
    json!({
        "circuit_enabled": true, "circuit_mode_of_operation": 0,
        "circuit_hand_read_mode": 0, "circuit_read_hand_contents": true,
        "circuit_condition":{"first_signal":parse_item_signal(key),"comparator":"<","constant":allowance(rate)*60+slack}
    })
}

// A dedicated make-up recipe may share both its feed and its product
// with stochastic recovery. Once the outlet can spill, a fast producer
// would otherwise turn another consumer's share into waste.
fn makeup_limit(plan: &FactoryPlan, b: &crate::extract::BranchSpec) -> Option<f64> {
    let ([(feed, amount)], [(key, rate)]) = (b.item_inputs.as_slice(), b.item_outputs.as_slice())
    else {
        return None;
    };
    let (_, spare) = plan
        .overflow_items
        .iter()
        .find(|(k, v)| k == feed && *v > 1e-7)?;
    if *amount <= 0.
        || plan
            .external_items
            .iter()
            .chain(&plan.target_outputs)
            .any(|(k, _)| k == feed)
        || !plan
            .branches
            .iter()
            .any(|p| p.is_direct_drop && p.item_outputs.iter().any(|(k, _)| k == feed))
        || !plan
            .branches
            .iter()
            .any(|p| p.index != b.index && p.item_inputs.iter().any(|(k, _)| k == feed))
    {
        return None;
    }
    let mut others = plan
        .branches
        .iter()
        .filter(|p| p.index != b.index && p.item_outputs.iter().any(|(k, _)| k == key));
    if !others.next()?.is_direct_drop || !others.all(|p| p.is_direct_drop) {
        return None;
    }
    let demand: f64 = plan
        .branches
        .iter()
        .flat_map(|p| &p.item_inputs)
        .filter(|(k, _)| k == key)
        .map(|p| p.1)
        .sum();
    // Replace even the entire random supply when necessary, but spend
    // no more than this recipe's own allocation plus the feed surplus.
    let cap = (demand * crate::extract::RECOVERY_RESERVE).min(rate * (1. + spare / amount));
    (cap >= *rate && cap < rate / b.exact_machines).then_some(cap)
}

pub(super) fn select<'a>(
    q: &mut Quotas<'a>,
    plan: &'a FactoryPlan,
    layout: &LayoutReport,
    entities: &[BlueprintEntity],
    reach: impl Fn(&str) -> Option<i32>,
) -> BTreeMap<&'a str, u32> {
    let mut hands = BTreeMap::new();
    // Meter only the hand that drops into the delivery box. A producer
    // may also send the same material to another machine or a local belt.
    // Reconstruct the contact from the endpoints, never from a gate ID.
    for d in &layout.output_chests {
        let Some((&key, _)) = q.rates.get_key_value(d.resource.as_str()) else {
            continue;
        };
        if q.diversions.contains(key)
            || q.supplies.contains(key)
            || layout
                .output_chests
                .iter()
                .filter(|other| other.resource == key)
                .count()
                != 1
        {
            continue;
        }
        let Some(bin) = entities.iter().find(|e| e.entity_number == d.entity) else {
            continue;
        };
        let mut arms = entities.iter().filter_map(|e| {
            let r = f64::from(reach(&e.name)?);
            let (dx, dy) = Direction::from_u8(e.direction.unwrap_or_default())?.delta();
            let (x, y) = (e.position.x, e.position.y);
            let (u, v) = (r * f64::from(dx), r * f64::from(dy));
            if (x - u, y - v) != (bin.position.x, bin.position.y) {
                return None;
            }
            plan.branches
                .iter()
                .zip(&layout.branch_layouts)
                .any(|(b, row)| {
                    !b.is_direct_drop
                        && b.item_outputs.len() == 1
                        && b.item_outputs[0].0 == key
                        && row.contains_machine(x + u, y + v)
                })
                .then_some(e.entity_number)
        });
        if let Some(id) = arms.next()
            && arms.next().is_none()
        {
            hands.insert(key, id);
        }
    }
    if !plan.branches.iter().any(|b| b.item_outputs.len() > 1) {
        return hands;
    }
    // Reconstruct contacts again on validation, independently of the
    // recorded gate IDs. No other arm may bypass the selected contact.
    let hand = |idx: usize, intake: bool| {
        let row = layout.branch_layouts.get(idx)?;
        let mut found = entities.iter().filter_map(|e| {
            let r = f64::from(reach(&e.name)?);
            let (dx, dy) = Direction::from_u8(e.direction.unwrap_or(0))?.delta();
            let z = if intake { -r } else { r };
            row.contains_machine(
                e.position.x + z * f64::from(dx),
                e.position.y + z * f64::from(dy),
            )
            .then_some(e.entity_number)
        });
        let id = found.next()?;
        found.next().is_none().then_some(id)
    };
    // A tap on the fuel that bootstraps the factory can consume the
    // entire return before the upstream burners refill. Meter that tap
    // at its only intake. Leave the other target free to drain its live
    // catalyst, which cannot safely be stored on a stopped output belt.
    if plan.target_outputs.len() == 2 && q.diversions.is_empty() && q.supplies.is_empty() {
        for b in &plan.branches {
            if b.is_direct_drop
                && b.machine_count == 1
                && let ([(key, load)], [(product, _)]) =
                    (b.item_inputs.as_slice(), b.item_outputs.as_slice())
                && plan.target_outputs.iter().any(|(p, _)| p == product)
                && !plan
                    .branches
                    .iter()
                    .any(|v| v.item_inputs.iter().any(|(p, _)| p == product))
                && plan
                    .cold_start_loops
                    .iter()
                    .flat_map(|v| &v.seeds)
                    .any(|s| s.fuel && &s.item == key)
                && let Some(id) = hand(b.index, true)
            {
                q.rates.clear();
                q.rates.insert(key, *load);
                q.supplies.insert(key.clone());
                hands.insert(key.as_str(), id);
                return hands;
            }
        }
    }
    let makes = |k: &str| {
        plan.branches
            .iter()
            .any(|b| b.item_outputs.iter().any(|(key, _)| key == k))
    };
    let uses = |k: &str| {
        plan.branches
            .iter()
            .any(|b| b.item_inputs.iter().any(|(key, _)| key == k))
    };
    for (&key, &rate) in &q.rates {
        let intake = q.supplies.contains(key);
        if hands.contains_key(key)
            || q.diversions.contains(key)
            || if intake {
                makes(key)
            } else {
                uses(key) || rate > 0.2
            }
        {
            continue;
        }
        let mut matches = plan.branches.iter().filter_map(|b| {
            let items = if intake {
                &b.item_inputs
            } else {
                &b.item_outputs
            };
            items
                .iter()
                .any(|(k, _)| k == key)
                .then_some((b, items.len()))
        });
        if let Some((b, 1)) = matches.next()
            && matches.next().is_none()
            && b.machine_count == 1
            && !b.is_direct_drop
            && let Some(id) = hand(b.index, intake)
        {
            hands.insert(key, id);
        }
    }

    // Two recipes may turn the same coproduct into the same intermediate
    // at different yields. If the high-yield machine does *all* the work,
    // too little coproduct is consumed for another target to be made.
    // Limit just that path, leaving the low-yield path work-conserving.
    for b in &plan.branches {
        let ([(feed, amount)], [(key, rate)]) =
            (b.item_inputs.as_slice(), b.item_outputs.as_slice())
        else {
            continue;
        };
        if q.rates.contains_key(key.as_str())
            || b.machine_count != 1
            || b.is_direct_drop
            || !b.fluid_inputs.is_empty()
            || !b.fluid_outputs.is_empty()
            || plan
                .external_items
                .iter()
                .chain(&plan.target_outputs)
                .any(|(k, _)| k == key)
            || !plan
                .branches
                .iter()
                .any(|p| p.item_outputs.len() > 1 && p.item_outputs.iter().any(|(k, _)| k == feed))
        {
            continue;
        }
        if let Some((_, surplus)) = plan.overflow_items.iter().find(|(k, _)| k == key) {
            if *surplus <= 1e-7
                && let Some(cap) = makeup_limit(plan, b)
                && let Some(id) = hand(b.index, false)
            {
                q.rates.insert(key, cap);
                hands.insert(key, id);
            }
            continue;
        }
        let mut others = plan
            .branches
            .iter()
            .filter(|p| p.index != b.index && p.item_outputs.iter().any(|(k, _)| k == key));
        if let Some(p) = others.next()
            && others.next().is_none()
            && let ([(src, qty)], [(_, v)]) = (p.item_inputs.as_slice(), p.item_outputs.as_slice())
            && p.fluid_inputs.is_empty()
            && p.fluid_outputs.is_empty()
            && src == feed
            && rate * qty > v * amount + 1e-8
            && let Some(id) = hand(b.index, false)
        {
            q.rates.insert(key, *rate * 1.005);
            hands.insert(key, id);
        }
    }
    hands
}
