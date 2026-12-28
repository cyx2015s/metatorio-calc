//! Time sharing for automatically selected solid recipes. All arithmetic
//! is on rates already expanded from the LP. There is no synthetic recipe.
use super::*;
use crate::extract::FurnaceMode;

fn input<'a>(b: &'a BranchSpec, parts: &Parts<'_>) -> Option<&'a str> {
    let [(key, rate)] = b.item_inputs.as_slice() else {
        return None;
    };
    (b.is_direct_drop
        && parts.ports.is_furnace(&b.machine) == Some(true)
        && b.fluid_inputs.is_empty()
        && b.fluid_outputs.is_empty()
        && b.furnace_modes.is_empty()
        && b.catalyst_items.is_empty()
        && b.footprint.1 >= 2
        && b.item_outputs.len() > 1
        && b.machine_count == 1
        && b.item_outputs
            .iter()
            .all(|(k, _)| k != key && parts.ports.spoil_ticks(k).is_none())
        && parts.ports.spoil_ticks(key).is_none()
        && parts.ports.automatic_recipe(&b.machine, key) == Some(b.recipe.as_str())
        && *rate > EPS
        && *rate <= 0.5 * parts.speed + EPS)
        .then_some(key)
}

pub(in crate::dense::chain) fn hand(parts: &Parts<'_>, item: &str, rate: f64) -> Option<u32> {
    let name = &parts.options.inserter_name;
    let tech = parts.options.tech_bonuses;
    if parts.ports.inserter_reach(name) != Some(1) {
        return None;
    }
    let max = parts.ports.hand_limit_for_item(item, None)?;
    (1..=max.min(64)).find(|&n| {
        parts.ports.stacked_arm_rate(
            name,
            tech,
            Some(n),
            parts.options.belt_stack_size,
            parts.speed,
        ) * towers::ARM_DUTY
            >= rate
    })
}

pub(super) fn combine(
    a: &BranchSpec,
    b: &BranchSpec,
    parts: &Parts<'_>,
) -> Option<(usize, BranchSpec)> {
    let first = input(a, parts)?;
    let other = input(b, parts)?;
    if first == other
        || a.recipe == b.recipe
        || a.machine != b.machine
        || a.machine_quality != b.machine_quality
        || a.recipe_quality != b.recipe_quality
        || a.machine_modules != b.machine_modules
        || a.footprint != b.footprint
        || a.beacon != b.beacon
    {
        return None;
    }
    let mut out = a.clone();
    out.activity = None;
    let mut yields = BTreeMap::new();
    let mut overlap = 0;
    for src in [a, b] {
        let (name, rate) = &src.item_inputs[0];
        hand(parts, name, *rate)?;
        out.furnace_modes.push(FurnaceMode {
            activity: src.activity,
            source: src.index,
            recipe: src.recipe.clone(),
            exact_machines: src.exact_machines,
            input: src.item_inputs[0].clone(),
            outputs: src.item_outputs.clone(),
        });
        for (key, r) in &src.item_outputs {
            if key == first || key == other {
                return None;
            }
            if yields.contains_key(key) {
                overlap += 1;
            }
            *yields.entry(key.clone()).or_insert(0.) += r;
        }
    }
    if overlap == 0 {
        return None;
    }
    out.item_inputs.extend_from_slice(&b.item_inputs);
    out.item_outputs = yields.into_iter().collect();
    out.exact_machines += b.exact_machines;
    // Allow a switch tick per individual craft, including alternating
    // arrivals. A chest isolates the automatic result chute.
    if out.exact_machines + out.item_inputs.iter().map(|x| x.1).sum::<f64>() / 60. > 1.
        || crate::layout::sorting::Sorter::new(&out, parts.ports, parts.options)?
            .buffer
            .is_none()
        || sorting::partition(&out, parts, 1., 1).ok()? != (1, 1)
    {
        return None;
    }
    Some((overlap, out))
}

fn join(x: &Block, y: &Block, parts: &Parts<'_>) -> Option<(usize, Block)> {
    let (overlap, branch) = combine(&x.branch, &y.branch, parts)?;
    let mut joined = x.clone();
    joined.branch = branch;
    for (k, lane) in &y.channels {
        if joined
            .channels
            .insert(k.clone(), *lane)
            .is_some_and(|old| old != *lane)
        {
            return None;
        }
    }
    Some((overlap, joined))
}

pub(super) fn share(blocks: &mut Vec<Block>, parts: &Parts<'_>, base: &FactoryPlan) -> usize {
    // Two competing pickups are safe candidates only if their supply
    // is internal. A free external belt could run at full speed forever.
    let closed = |b: &BranchSpec| {
        input(b, parts).is_some_and(|key| {
            !base
                .external_items
                .iter()
                .chain(&base.target_outputs)
                .any(|(k, _)| k == key)
                && base.branches.iter().any(|maker| {
                    maker.item_outputs.len() == 1
                        && maker.item_outputs[0].0 == key
                        && maker
                            .item_inputs
                            .iter()
                            .any(|(k, _)| b.item_outputs.iter().any(|(m, _)| k == m))
                })
        })
    };
    let mut options = Vec::new();
    for (i, x) in blocks.iter().enumerate() {
        if !closed(&x.branch) {
            continue;
        }
        for (j, y) in blocks.iter().enumerate().skip(i + 1) {
            if closed(&y.branch)
                && let Some((shared, b)) = join(x, y, parts)
            {
                options.push((std::cmp::Reverse(shared), i, j, b));
            }
        }
    }
    options.sort_by_key(|r| (r.0, r.1, r.2));
    let mut used = BTreeSet::new();
    let mut dropped = BTreeSet::new();
    for (_, i, j, b) in options {
        if used.contains(&i) || used.contains(&j) {
            continue;
        }
        used.insert(i);
        used.insert(j);
        dropped.insert(j);
        blocks[i] = b;
    }
    let mut i = 0;
    blocks.retain(|_| {
        i += 1;
        !dropped.contains(&(i - 1))
    });
    dropped.len()
}
