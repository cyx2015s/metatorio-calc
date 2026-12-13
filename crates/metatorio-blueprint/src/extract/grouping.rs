//! Repartition a busy intermediate by downstream demand. Work backwards
//! so splitting today's producer also updates tomorrow's consumer list.
//! Each group has a single delivery band. Its producers may still need
//! separate rows to respect input, output and pickup limits.
use super::{
    BranchSpec, BusPlan, FluidPortRegistry, balance, recycling, scaled_branch,
    split_high_throughput_branches,
};
use crate::{LayoutOptions, bus_opt::Allocation};
use std::collections::{BTreeMap, BTreeSet};

mod conversion;

const EPS: f64 = 1e-7;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Placement {
    /// Put the supply as close as possible to the consumers.
    Local,
    /// Keep the suppliers together. Lower bands serve the last users
    /// on the bus, so install these producers first.
    Parallel,
    /// Produce a slow shared ingredient at each user, even when it
    /// would fit on one continuous belt.
    Dedicated,
}

// An underfed producer that consumes several units per craft can stop
// multiple downstream recipes. Count distinct processes, not duplicate
// columns of one recipient. Two users still fit a single binary fork.
fn high_input_ratio(b: &BranchSpec) -> bool {
    let [(_, rate)] = b.item_outputs.as_slice() else {
        return false;
    };
    b.item_inputs.iter().any(|(_, r)| *r > 2. * rate + EPS)
}

fn shared_bottleneck(plan: &BusPlan) -> bool {
    // This search starts at a single-input conversion. Splitting
    // a whole assembly with several different feeds at every user
    // can multiply all of its upstream interfaces.
    plan.branches
        .iter()
        .filter(|b| {
            b.item_inputs.len() == 1
                && b.fluid_inputs.is_empty()
                && b.fluid_outputs.is_empty()
                && high_input_ratio(b)
        })
        .any(|b| {
            let key = &b.item_outputs[0].0;
            let internal = b
                .item_inputs
                .iter()
                .any(|(k, _)| !plan.external_items.iter().any(|(x, _)| x == k));
            internal
                && plan
                    .branches
                    .iter()
                    .filter(|p| p.item_inputs.iter().any(|(name, _)| name == key))
                    .map(|p| p.recipe.as_str())
                    .collect::<BTreeSet<_>>()
                    .len()
                    >= 3
        })
}

fn small_inputs_first(plan: &BusPlan) -> Vec<usize> {
    // Large early draws on the same ingredient can delay a small
    // prerequisite by minutes. Only reorder topologically ready rows.
    let raw = &plan.external_items;
    let mut ranking: Vec<_> = (0..plan.branches.len()).collect();
    ranking.sort_by_key(|&i| &plan.branches[i].recipe);
    let draw = |i: usize| {
        plan.branches[i]
            .item_inputs
            .iter()
            .filter(|(key, _)| !raw.iter().any(|(name, _)| name == key))
            .map(|(_, r)| *r)
            .fold(0., f64::max)
    };
    ranking.sort_by(|&i, &j| draw(i).total_cmp(&draw(j)));
    recycling::upstream_first(&plan.branches, ranking)
}

fn same_process(a: &BranchSpec, b: &BranchSpec) -> bool {
    if a.exact_machines <= 0. || b.exact_machines <= 0. {
        return false;
    }
    // Setting the numerical work to zero leaves the complete identity,
    // including quality, module slots, fuel and every material key.
    let identity = |b: &BranchSpec| {
        let mut key = scaled_branch(b, 0., 0);
        key.index = 0;
        key
    };
    if identity(a) != identity(b) {
        return false;
    }
    let ratio = a.exact_machines / b.exact_machines;
    fn rates(b: &BranchSpec) -> impl Iterator<Item = &(String, f64)> {
        b.item_inputs
            .iter()
            .chain(&b.item_outputs)
            .chain(&b.fluid_inputs)
            .chain(&b.fluid_outputs)
    }
    rates(a)
        .zip(rates(b))
        .all(|((_, x), (_, y))| (x - y * ratio).abs() <= 1e-9 * x.abs().max(1.))
}

/// Replace a bank of identical externally fed machines with one column
/// per machine. With no downstream machine to reach, each belt can end
/// at a short arm. Unlike a mixed belt, both lanes carry the same item.
/// Preserve the continuous work, individual item keys, and all modules.
pub(crate) fn individual(
    source: &BusPlan,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
) -> Option<BusPlan> {
    let first = source.branches.first()?;
    if !(5..=6).contains(&first.item_inputs.len())
        || !source.cold_start_loops.is_empty()
        || !source.bus_opt.lines.is_empty()
        || first.beacon.is_some()
        || first.is_direct_drop
        || first.is_spoil_buffer
        || first.footprint.0 < 3
        || first.footprint.1 < 3
        || !first.catalyst_items.is_empty()
        || first.item_outputs.len() != 1
        || !first.fluid_inputs.is_empty()
        || !first.fluid_outputs.is_empty()
        || first
            .item_inputs
            .iter()
            .any(|(k, _)| !source.external_items.iter().any(|(name, _)| name == k))
        || first
            .item_inputs
            .iter()
            .chain(&first.item_outputs)
            .any(|(key, _)| ports.spoil_ticks(key).is_some())
        || options.belt_stack_size != 1
        || !source.branches.iter().all(|b| same_process(first, b))
    {
        return None;
    }
    let arm = ports
        .arm(1, "bulk-inserter")
        .or_else(|| ports.arm(1, &options.inserter_name))?;
    let belt = options.effective_belt_spec().items_per_sec;
    let pickup = ports.arm_rate(arm, options.tech_bonuses);
    // One hand can be turning while the second acquires its batch.
    // Reserve capacity for the turns at the end of the two main belts.
    let work = source
        .branches
        .iter()
        .map(|b| b.exact_machines)
        .sum::<f64>();
    let mut full = scaled_branch(first, work / first.exact_machines, 1);
    full.item_inputs
        .sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let mut load = work.max(full.item_outputs[0].1 / pickup.min(belt / 2.));
    for (i, (_, rate)) in full.item_inputs.iter().enumerate() {
        let arms = if i < 2 { 2. } else { 1. };
        load = load.max(rate / (arms * 0.85 * pickup).min(belt));
    }
    let count = (load - 1e-9).ceil().max(1.) as usize;
    let installed = source
        .branches
        .iter()
        .map(|b| b.machine_count)
        .sum::<usize>();
    if count >= installed {
        return None;
    }
    let mut candidate = source.clone();
    let unit = scaled_branch(&full, 1. / count as f64, 1);
    candidate.branches = (0..count)
        .map(|index| BranchSpec {
            index,
            ..unit.clone()
        })
        .collect();
    balance::rebuild(&mut candidate, ports, belt, Allocation::Individual);
    Some(candidate)
}

fn demands(
    branches: &[BranchSpec],
    key: &str,
    cap: f64,
    placement: Placement,
) -> BTreeMap<usize, f64> {
    let mut users: Vec<_> = branches
        .iter()
        .enumerate()
        .filter_map(|(i, b)| {
            let rate = b
                .item_inputs
                .iter()
                .filter(|(k, _)| k == key)
                .map(|p| p.1)
                .sum::<f64>();
            (rate > EPS).then_some((i, rate))
        })
        .collect();
    if placement == Placement::Parallel {
        users.reverse();
    }
    let mut groups = Vec::<(usize, f64)>::new();
    for (i, d) in users {
        if let Some((first, rate)) = groups.last_mut()
            && *rate + d <= cap + EPS
        {
            *rate += d;
            *first = (*first).min(i);
        } else {
            groups.push((i, d));
        }
    }
    groups.into_iter().collect()
}

struct Grouping<'a> {
    external: Vec<String>,
    ports: &'a FluidPortRegistry,
    options: &'a LayoutOptions,
    speed: f64,
    capacity: f64,
    placement: Placement,
    separate: &'a BTreeSet<String>,
}

impl Grouping<'_> {
    fn replace(&self, parts: &mut Vec<BranchSpec>, key: &str) -> bool {
        let makes = |b: &BranchSpec| b.item_outputs.iter().any(|(k, _)| k == key);
        let sources: Vec<_> = parts.iter().enumerate().filter(|(_, b)| makes(b)).collect();
        let Some(&(start, first)) = sources.first() else {
            return false;
        };
        if first.item_outputs.len() != 1
            || first.item_outputs[0].1 <= EPS
            || !sources.iter().all(|(_, b)| same_process(first, b))
        {
            return false;
        }
        let supply = sources
            .iter()
            .map(|(_, b)| b.item_outputs[0].1)
            .sum::<f64>();
        let separate = self.placement == Placement::Dedicated
            && (high_input_ratio(first) || self.separate.contains(key));
        if supply <= self.capacity + EPS && !separate {
            return false;
        }
        let limit = if separate { 0. } else { self.capacity };
        let needs = demands(parts, key, limit, self.placement);
        if needs.is_empty()
            || sources.last().unwrap().0 >= *needs.first_key_value().unwrap().0
            || (needs.values().sum::<f64>() - supply).abs() > EPS
        {
            return false;
        }
        let mut replacements = BTreeMap::new();
        for (i, rate) in needs {
            let share = rate / first.item_outputs[0].1;
            let count = (first.exact_machines * share - 1e-9).ceil().max(1.) as usize;
            let batch = scaled_branch(first, share, count);
            let rows = split_high_throughput_branches(
                vec![batch],
                &self.external,
                self.ports,
                self.speed,
                self.options,
            );
            replacements.insert(i, rows);
        }
        let mut result = Vec::with_capacity(parts.len());
        for (idx, b) in std::mem::take(parts).into_iter().enumerate() {
            if idx == start && self.placement == Placement::Parallel {
                result.extend(
                    std::mem::take(&mut replacements)
                        .into_values()
                        .rev()
                        .flatten(),
                );
            }
            if makes(&b) {
                continue;
            }
            if let Some(rows) = replacements.remove(&idx) {
                result.extend(rows);
            }
            result.push(b);
        }
        *parts = result;
        true
    }
}

/// Only price another complete routing when the current order already
/// has several cross-band transfers. A factory can use two ordinary
/// two-way interfaces. An isolated panel must feed its entire demand
/// on its own, even when there are just two bands.
pub(crate) fn proposed(
    original: &BusPlan,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
    placement: Placement,
) -> Option<BusPlan> {
    let pressure = balance::band_pressure(original);
    if pressure.split_transfers > 0
        && let Some(paired) = conversion::paired(original, ports, options)
    {
        return Some(paired);
    }
    if original.target_outputs.len() != 1 {
        return None;
    }
    let speed = options.effective_belt_spec().items_per_sec;
    if pressure.split_transfers < 4
        && (placement != Placement::Local || super::lines::whole_transfers(original, speed) < 4)
    {
        return None;
    }
    let mut supply = BTreeMap::new();
    for (k, r) in original.branches.iter().flat_map(|b| &b.item_outputs) {
        *supply.entry(k).or_insert(0.) += r;
    }
    let capacity = crate::belt_lanes::lane_capacity(options.effective_belt_spec().items_per_sec);
    let lanes = if placement == Placement::Parallel {
        1.
    } else {
        3.
    };
    if !supply.into_iter().any(|(key, rate)| {
        rate > lanes * capacity + EPS
            && original
                .branches
                .iter()
                .any(|b| b.item_inputs.iter().any(|(k, _)| k == key))
    }) {
        return None;
    }
    let placement = if placement == Placement::Parallel && shared_bottleneck(original) {
        Placement::Dedicated
    } else {
        placement
    };
    let base = candidate(original, ports, options, placement, &BTreeSet::new())?;
    if placement == Placement::Dedicated && balance::band_pressure(&base).split_transfers > 0 {
        // If an internal tap still spans bands, assign that producer
        // separately as well. Rebuild ONCE from the same solved rows.
        let separate = base
            .bus_opt
            .segment_flows
            .iter()
            .filter(|flow| !flow.is_fluid && flow.east_lanes > 1)
            .map(|flow| flow.resource.clone())
            .collect();
        if let Some(split) = candidate(original, ports, options, placement, &separate)
            && balance::band_pressure(&split).split_transfers == 0
        {
            return Some(split);
        }
    }
    Some(base)
}

fn candidate(
    original: &BusPlan,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
    placement: Placement,
    separate: &BTreeSet<String>,
) -> Option<BusPlan> {
    let stacked = options.belt_stack_size > 1 && placement == Placement::Local;
    if !original.cold_start_loops.is_empty()
        || (options.belt_stack_size > 1 && !stacked)
        || original.branches.iter().any(|b| {
            b.is_direct_drop
                || b.is_spoil_buffer
                || (b.beacon.is_some() && !stacked)
                || !b.catalyst_items.is_empty()
                || b.item_inputs.len() > 4
                || b.item_outputs
                    .iter()
                    .any(|(k, _)| ports.spoil_ticks(k).is_some())
        })
        || !recycling::variable_products(&original.branches, ports).is_empty()
    {
        return None;
    }
    let speed = options.effective_belt_spec().items_per_sec;
    let rules = Grouping {
        external: original
            .external_items
            .iter()
            .map(|(k, _)| k.clone())
            .collect(),
        ports,
        options,
        speed,
        placement,
        separate,
        capacity: crate::belt_lanes::lane_capacity(speed),
    };
    let order = if placement == Placement::Dedicated {
        small_inputs_first(original)
    } else {
        balance::supply_order(&original.branches)
    };
    let mut parts: Vec<_> = order
        .into_iter()
        .map(|i| original.branches[i].clone())
        .collect();
    let mut seen: BTreeSet<_> = original
        .target_outputs
        .iter()
        .chain(&original.overflow_items)
        .chain(&original.terrain_demand_items)
        .chain(&original.external_items)
        .map(|(k, _)| k.clone())
        .collect();
    let keys: Vec<_> = parts
        .iter()
        .rev()
        .filter_map(|b| {
            let [(key, _)] = b.item_outputs.as_slice() else {
                return None;
            };
            (b.fluid_outputs.is_empty() && seen.insert(key.clone())).then(|| key.clone())
        })
        .collect();
    let mut changed = false;
    for key in keys {
        changed |= rules.replace(&mut parts, &key);
        // Bound the growth of a long chain with many small distinct taps.
        if parts.len() > original.branches.len() * 2 {
            return None;
        }
    }
    if !changed {
        return None;
    }
    for (index, b) in parts.iter_mut().enumerate() {
        b.index = index;
    }
    let mut plan = original.clone();
    plan.branches = parts;
    let allocation = match placement {
        Placement::Local => Allocation::Local,
        Placement::Dedicated => Allocation::Dedicated,
        Placement::Parallel => Allocation::Aligned { imports: true },
    };
    balance::rebuild(&mut plan, ports, speed, allocation);
    Some(plan)
}

/// Supply independent slow users without borrowing throughput from
/// the neighbouring group. These are ceilings on installed equipment,
/// not multipliers on material flow. One additional machine shared
/// among co-products leaves room for the competing fluid outlets to
/// fill while the downstream tanks and pipelines are still empty.
pub(crate) fn reserve_dedicated(plan: &mut BusPlan, speed: f64) {
    // A two-way tap cannot draw from more than two incoming belts.
    // A faster first row on a third band just fills its own buffer
    // while the last consumer waits. Keep the ordinary margin there.
    let spare = plan
        .external_items
        .iter()
        .all(|(_, r)| *r <= 2. * speed + EPS);
    let mut coproduct = false;
    for b in &mut plan.branches {
        if !coproduct && b.fluid_outputs.len() > 1 && b.item_outputs.is_empty() {
            b.machine_count += 1;
            coproduct = true;
        }
        let ([(input, _)], [(output, _)]) = (b.item_inputs.as_slice(), b.item_outputs.as_slice())
        else {
            continue;
        };
        if !spare
            || !b.fluid_inputs.is_empty()
            || !b.fluid_outputs.is_empty()
            || !plan.external_items.iter().any(|(k, _)| k == input)
            || plan.target_outputs.iter().any(|(k, _)| k == output)
        {
            continue;
        }
        // Allow up to twice the 6% reverse-feed margin when several
        // consumers are isolated. The assembled plant has a separate
        // global bound on extra equipment.
        b.machine_count = b
            .machine_count
            .max((1.12 * b.exact_machines - 1e-9).ceil() as usize);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_cuts_follow_consumer_order_and_preserve_whole_bands() {
        let mut b = crate::tests::many_plan(1, 1).branches.remove(0);
        let parts = [6., 4., 6., 3.].map(|rate| {
            b.item_inputs[0].1 = rate;
            b.clone()
        });
        assert_eq!(
            demands(&parts, "in-00", 10., Placement::Local),
            BTreeMap::from([(0, 10.), (2, 9.)])
        );
        assert_eq!(
            demands(&parts[..3], "in-00", 10., Placement::Parallel),
            BTreeMap::from([(0, 6.), (1, 10.)])
        );
    }

    #[test]
    fn point_of_use_feeds_count_recipes_and_conserve_fractional_work() {
        let mut plan = crate::tests::many_plan(1, 5);
        let mut upstream = plan.branches.remove(0);
        upstream.recipe = "sheet".into();
        upstream.item_inputs = vec![("ore".into(), 9.)];
        upstream.item_outputs = vec![("sheet".into(), 9.)];
        let mut slow = upstream.clone();
        slow.recipe = "formed".into();
        slow.item_inputs = upstream.item_outputs.clone();
        slow.item_outputs = vec![("formed".into(), 3.)];
        let users = ["a", "b", "c"]
            .into_iter()
            .zip([0.5, 1., 1.5])
            .map(|(name, rate)| {
                let mut b = crate::tests::many_plan(1, 1).branches.remove(0);
                b.recipe = name.into();
                b.item_inputs = vec![("formed".into(), rate)];
                b.item_outputs = vec![(name.into(), 1.)];
                b
            });
        plan.branches = vec![upstream, slow];
        plan.branches.extend(users);
        assert!(shared_bottleneck(&plan));
        plan.branches[4].recipe = "b".into();
        assert!(!shared_bottleneck(&plan));
        plan.branches[4].recipe = "c".into();
        let mut rows = plan.branches;
        let ports = FluidPortRegistry::default();
        let options = LayoutOptions::default();
        let mut rules = Grouping {
            external: vec!["ore".into()],
            ports: &ports,
            options: &options,
            speed: 30.,
            capacity: 15.,
            placement: Placement::Local,
            separate: &BTreeSet::new(),
        };
        assert!(!rules.replace(&mut rows, "formed"));
        rules.placement = Placement::Dedicated;
        assert!(rules.replace(&mut rows, "formed"));
        assert_eq!(rows.len(), 7);
        let mut work = 0.;
        for pair in rows[1..].as_chunks::<2>().0 {
            assert_eq!(pair[0].recipe, "formed");
            assert_eq!(pair[0].item_outputs, pair[1].item_inputs);
            assert!((pair[0].item_inputs[0].1 - 3. * pair[1].item_inputs[0].1).abs() < 1e-8);
            work += pair[0].exact_machines;
        }
        assert!((work - 5.).abs() < 1e-8);
    }

    #[test]
    fn never_mix_different_equipment_or_fuel_ratios() {
        let base = crate::tests::many_plan(2, 3).branches.remove(0);
        let mut half = scaled_branch(&base, 0.5, 2);
        half.index = 6;
        assert!(same_process(&base, &half));
        half.machine_quality = "rare".into();
        assert!(!same_process(&base, &half));
        half.machine_quality = base.machine_quality.clone();
        half.item_inputs[1].1 += 1e-4;
        assert!(!same_process(&base, &half));
    }
}
