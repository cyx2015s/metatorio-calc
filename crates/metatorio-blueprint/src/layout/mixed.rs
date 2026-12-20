//! Inventory feedback on a closed, multi-material belt.
use super::{LayoutOptions, parse_item_signal};
use serde_json::{Value, json};
pub(crate) fn limit(rate: f64, o: &LayoutOptions, tiles: usize, product: bool) -> u32 {
    let stack = o.belt_stack_size.max(1);
    // Eight unstacked positions per tile across both lanes. An arm
    // missing its next stack may have to wait one whole revolution.
    let lap = 8. * tiles as f64 * f64::from(stack) / o.effective_belt_spec().items_per_sec;
    if product {
        return ((rate * lap).ceil() as u32).max(1);
    }
    ((lap * rate).ceil() as u32)
        .div_ceil(stack)
        .max(2)
        .saturating_mul(stack)
}
/// Both ends of the intermediate handoff must carry the full LP
/// flow. Reserve one fifth of each swing for an intervening stack.
pub(crate) fn transfer(
    product: &(String, f64),
    o: &LayoutOptions,
    ports: &super::FluidPortRegistry,
) -> Option<u32> {
    let arm = &o.inserter_name;
    if !ports.can_filter(arm) || ports.inserter_reach(arm) != Some(1) {
        return None;
    }
    let max = ports
        .hand_capacity(arm, o.tech_bonuses)?
        .min(ports.hand_limit_for_item(&product.0, None)?);
    (1..=max.min(64))
        .find(|&n| ports.arm_rate_with_limit(arm, o.tech_bonuses, Some(n)) * 0.8 >= product.1)
}

pub(crate) fn gate(item: &str, limit: u32, arm: bool) -> Value {
    let mut behavior = json!({
        "circuit_enabled":true,
        "circuit_condition":{"first_signal":parse_item_signal(item),"comparator":"<","constant":limit}
    });
    if arm {
        behavior["circuit_mode_of_operation"] = json!(0);
    } else {
        behavior["circuit_contents_read_mode"] = json!(0);
        behavior["circuit_read_hand_contents"] = json!(false);
    }
    behavior
}

use super::{Blueprint, BlueprintEntity, Direction, FactoryPlan, LayoutReport};
use std::collections::{HashMap, HashSet};

pub(crate) fn demand<'a>(
    makers: impl IntoIterator<Item = &'a crate::extract::BranchSpec>,
) -> Vec<(String, f64)> {
    let mut total = Vec::<(String, f64)>::new();
    for a in makers {
        for (name, amount) in &a.item_inputs {
            if let Some((_, n)) = total.iter_mut().find(|(k, _)| k == name) {
                *n += amount;
            } else {
                total.push((name.clone(), *amount))
            }
        }
    }
    total
}

type Tile = (i32, i32);
fn along(e: &BlueprintEntity, n: i32) -> Option<Tile> {
    let (x, y) = Direction::from_u8(e.direction.unwrap_or_default())?.delta();
    Some((
        e.position.x.floor() as i32 + n * x,
        e.position.y.floor() as i32 + n * y,
    ))
}

pub(crate) fn sensor() -> Value {
    json!({"circuit_contents_read_mode":1,"circuit_read_hand_contents":true})
}

// Verify the belt and the electric network independently. Every tile
// contributes its own inventory, including corners and side loads.
// A second red network or one missing reader changes the feedback law.
pub(crate) fn verify(
    bp: &Blueprint,
    plan: &FactoryPlan,
    layout: &LayoutReport,
    o: &LayoutOptions,
    ports: Option<&super::FluidPortRegistry>,
    indices: &HashMap<u32, usize>,
    tiles: &HashMap<Tile, usize>,
) -> Option<()> {
    if layout.mixed_loops.is_empty() {
        return Some(());
    }
    let entity = |id: &u32| bp.entities.get(*indices.get(id)?);
    let at = |p: Tile| bp.entities.get(*tiles.get(&p)?);
    let mut adj = HashMap::<u32, Vec<(u32, u32, u32)>>::new();
    for &[a, u, b, v] in &bp.wires {
        adj.entry(a).or_default().push((u, b, v));
        adj.entry(b).or_default().push((v, a, u));
    }
    let mut used = HashSet::new();
    let mut branches = HashSet::new();
    let belt = o.effective_belt_spec().belt_name;
    for m in &layout.mixed_loops {
        let b = plan.branches.get(m.receiver)?;
        if !branches.insert(m.receiver)
            || b.machine_count != 1
            || !b.is_direct_drop
            || m.makers.is_empty()
            || m.makers.len() != b.item_inputs.len()
        {
            return None;
        }
        let mut union = Vec::new();
        for (a, (item, d)) in m.makers.iter().zip(&b.item_inputs) {
            let z = plan.branches.get(a.branch)?;
            let [(p, rate)] = z.item_outputs.as_slice() else {
                return None;
            };
            if !branches.insert(a.branch)
                || z.machine_count != 1
                || p != item
                || (rate - d).abs() > 1e-7
                || &a.release.item != p
                || plan
                    .external_items
                    .iter()
                    .chain(&plan.target_outputs)
                    .chain(&plan.overflow_items)
                    .chain(&plan.terrain_demand_items)
                    .any(|(k, _)| k == p)
                || plan.branches.iter().any(|q| {
                    (q.item_inputs.iter().any(|(k, _)| k == p)
                        && !layout.mixed_loops.iter().any(|x| x.receiver == q.index))
                        || (q.item_outputs.iter().any(|(k, _)| k == p)
                            && !layout.mixed_loops.iter().any(|x| x.owns(q.index)))
                })
            {
                return None;
            }
            union.push(z);
        }
        let inputs = demand(union);
        if m.feeds.len() != inputs.len()
            || b.item_outputs
                .iter()
                .any(|(k, r)| !inputs.iter().any(|(q, v)| q == k && v > r))
        {
            return None;
        }
        let mut ids: HashSet<_> = m.tiles.iter().copied().collect();
        if ids.len() != m.tiles.len() || ids.len() < 4 {
            return None;
        }
        let mut now = *m.tiles.first()?;
        let mut path = HashSet::new();
        while path.insert(now) {
            let e = entity(&now)?;
            if !ids.contains(&now) || e.name != belt || e.control_behavior != Some(sensor()) {
                return None;
            }
            now = at(along(e, 1)?)?.entity_number;
        }
        if path != ids || now != m.tiles[0] {
            return None;
        }
        let into_ring = |e: &BlueprintEntity| -> Option<()> {
            let to = at(along(e, 1)?)?;
            let a = Direction::from_u8(e.direction.unwrap_or_default())?.delta();
            let b = Direction::from_u8(to.direction.unwrap_or_default())?.delta();
            (path.contains(&to.entity_number) && a.0 * b.0 + a.1 * b.1 == 0).then_some(())
        };
        for (f, (item, r)) in m.feeds.iter().zip(&inputs) {
            let g = entity(&f.gate)?;
            if f.item != *item
                || f.limit != limit(*r, o, m.tiles.len(), false)
                || !ids.insert(f.gate)
                || g.name != belt
                || g.control_behavior != Some(gate(item, f.limit, false))
            {
                return None;
            }
            into_ring(g)?;
        }
        for maker_info in &m.makers {
            let a = plan.branches.get(maker_info.branch)?;
            let (p, rate) = a.item_outputs.first()?;
            let f = &maker_info.release;
            let hand = entity(&f.gate)?;
            let [filter] = hand.filters.as_slice() else {
                return None;
            };
            let signal = parse_item_signal(p);
            let maker = at(along(hand, 1)?)?;
            let batch = transfer(&a.item_outputs[0], o, ports?)?;
            if f.limit != limit(*rate, o, m.tiles.len(), true).max(batch)
                || !ids.insert(f.gate)
                || hand.name != o.inserter_name
                || hand.control_behavior != Some(gate(p, f.limit, true))
                || hand.override_stack_size != Some(batch)
                || hand.use_filters != Some(true)
                || filter.index != 1
                || filter.name != signal.name
                || filter.quality != signal.quality
                || maker.name != a.machine
                || !layout
                    .branch_layouts
                    .get(maker_info.branch)?
                    .contains_machine(maker.position.x, maker.position.y)
            {
                return None;
            }
            let first = at(along(hand, -1)?)?;
            let mid = at(along(first, 1)?)?;
            let last = at(along(mid, 1)?)?;
            if mid.entity_number != maker_info.product_belt
                || [first, mid, last]
                    .iter()
                    .any(|e| e.name != belt || e.direction != mid.direction)
                || first.control_behavior.is_some()
                || last.control_behavior.is_some()
            {
                return None;
            }
            into_ring(last)?;
            if super::quota::bank_rate(plan, maker_info.branch).is_some()
                && !layout.bank_quotas.iter().any(|q| {
                    q.branch == maker_info.branch
                        && q.splitter.is_none()
                        && q.counter.gates.get(p) == Some(&maker_info.product_belt)
                })
            {
                return None;
            }
        }
        let mut q = vec![now];
        let mut seen = HashSet::new();
        while let Some(id) = q.pop() {
            if !seen.insert(id) {
                continue;
            }
            if !ids.contains(&id) || !used.insert(id) {
                return None;
            }
            for &(x, n, y) in adj.get(&id)? {
                if x != 1 || y != 1 {
                    return None;
                }
                q.push(n);
            }
        }
        if seen != ids {
            return None;
        }
    }
    Some(())
}
