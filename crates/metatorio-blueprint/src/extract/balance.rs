//! Alternative routing for wide production chains. With opposing flows,
//! many partially loaded bands can stop a producer or starve a branch even
//! when the sum of their LP rates fits. Expose that risk separately from
//! the wire-length heuristic used for ordinary branch ordering.
use std::collections::{BTreeMap, BTreeSet};

use super::recycling;
use crate::bus_opt::{Allocation, build_tracks, evaluate_order_cost};
use crate::{BusPlan, FluidPortRegistry};

/// Structural congestion indicators, not simulated rates. Count only
/// multi-band intermediates. External ports and intentional feedback
/// loops have different semantics and retain their established ordering.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BandPressure {
    pub reverse_tracks: usize,
    pub split_transfers: usize,
}

// When a source spans zero and another source produces the same item,
// a priority split can leave one side empty while the other source is
// blocked. The dual case is a consumer fed from opposite directions.
// A solitary source or consumer has no competing peer at its fork.
fn contested_fork(cuts: &[f64]) -> bool {
    let (mut suppliers, mut users) = (0, 0);
    let (mut split_supply, mut split_demand) = (false, false);
    for pair in cuts.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if b > a + 1e-7 {
            suppliers += 1;
            split_supply |= a < -1e-7 && b > 1e-7;
        } else if a > b + 1e-7 {
            users += 1;
            split_demand |= b < -1e-7 && a > 1e-7;
        }
    }
    (split_supply && suppliers > 1) || (split_demand && users > 1)
}

pub fn band_pressure(plan: &BusPlan) -> BandPressure {
    let mut result = BandPressure::default();
    let inputs: BTreeSet<_> = plan
        .branches
        .iter()
        .flat_map(|b| b.item_inputs.iter().map(|(k, _)| k))
        .collect();
    let sources: BTreeSet<_> = plan
        .branches
        .iter()
        .flat_map(|b| b.item_outputs.iter().map(|(k, _)| k))
        .collect();
    for flow in &plan.bus_opt.segment_flows {
        let w = flow.band_capacity;
        if flow.is_fluid
            || w <= 0.
            || flow.east_lanes + flow.west_lanes < 2
            || !inputs.contains(&flow.resource)
            || !sources.contains(&flow.resource)
        {
            continue;
        }
        if flow.east_lanes == 1 && flow.west_lanes == 1 && !contested_fork(&flow.cut_net_flows) {
            continue;
        }
        result.reverse_tracks += flow.west_lanes;
        for cut in flow.cut_net_flows.windows(2) {
            let lo = cut[0].min(cut[1]);
            let hi = cut[0].max(cut[1]);
            // A branch crossing zero uses both bus directions. A branch
            // ending exactly on a boundary still needs only one tap.
            let crosses = if flow.east_boundaries.is_empty() || lo < -1e-7 {
                ((lo + 1e-7) / w).ceil() * w < hi - 1e-7
            } else {
                let i = flow.east_boundaries.partition_point(|&b| b <= lo + 1e-7);
                flow.east_boundaries.get(i).is_some_and(|b| *b < hi - 1e-7)
            };
            if crosses {
                result.split_transfers += 1;
            }
        }
    }
    result
}

pub(super) fn supply_order(branches: &[super::BranchSpec]) -> Vec<usize> {
    let mut ranking: Vec<_> = (0..branches.len()).collect();
    ranking.sort_by_key(|&i| &branches[i].recipe);
    recycling::upstream_first(branches, ranking)
}

pub(crate) fn upstream_candidate(
    original: &BusPlan,
    ports: &FluidPortRegistry,
    speed: f64,
) -> Option<BusPlan> {
    let pressure = band_pressure(original);
    if pressure.reverse_tracks == 0
        || !original.cold_start_loops.is_empty()
        || original.branches.iter().any(|b| {
            b.is_spoil_buffer
                || !b.catalyst_items.is_empty()
                || b.item_inputs.iter().chain(&b.item_outputs).any(|(k, _)| {
                    ports.spoil_ticks(k).is_some()
                        && !(ports.spoils_without_item(k)
                            && original.external_items.iter().any(|(key, _)| key == k))
                })
        })
        || !recycling::variable_products(&original.branches, ports).is_empty()
    {
        return None;
    }
    let order = supply_order(&original.branches);
    let mut plan = original.clone();
    for (i, &idx) in order.iter().enumerate() {
        plan.branches[i].clone_from(&original.branches[idx]);
        plan.branches[i].index = i;
    }

    rebuild(&mut plan, ports, speed, Allocation::Balanced);
    let candidate = band_pressure(&plan);
    // Allow extra rows only within the original unshared track budget.
    // Purely cosmetic reorderings stay with the compact solution.
    (candidate.reverse_tracks < pressure.reverse_tracks
        && candidate.split_transfers <= pressure.split_transfers
        && plan.bus_opt.packed_item_rows <= original.bus_opt.total_item_tracks)
        .then_some(plan)
}

pub(crate) fn rebuild(
    plan: &mut BusPlan,
    ports: &FluidPortRegistry,
    speed: f64,
    allocation: Allocation,
) {
    // Rebuild all cut intervals, including fluids and terrain demands,
    // without solving the LP or changing any per-branch machine count.
    let map = |v: &[(String, f64)]| v.iter().cloned().collect::<BTreeMap<_, _>>();
    let external = map(&plan.external_items);
    let overflow = map(&plan.overflow_items);
    let mut items = map(&plan.terrain_demand_items);
    let mut fluids = map(&plan.terrain_demand_fluids);
    for (key, rate) in &plan.target_outputs {
        if let Some(name) = key.strip_prefix("fluid:") {
            *fluids.entry(name.into()).or_default() += rate;
        } else {
            *items.entry(key.clone()).or_default() += rate;
        }
    }
    let mut exits = items.clone();
    for (key, rate) in &overflow {
        *exits.entry(key.clone()).or_default() += rate;
    }
    let order: Vec<_> = (0..plan.branches.len()).collect();
    let score = evaluate_order_cost(&plan.branches, &order, &external, &exits, ports, speed);
    plan.bus_opt = build_tracks(
        &plan.branches,
        &external,
        &items,
        &overflow,
        &map(&plan.external_fluids),
        &fluids,
        &map(&plan.overflow_fluids),
        speed,
        plan.bus_opt.initial_cost,
        score,
        allocation,
    );
}

/// A shortage on a slow shared feeder can outlive a long warm-up:
/// upstream taps fill buffers before their downstream neighbours see
/// any supply. Estimate potential consumption after rounding to physical
/// machines. Preserve LP flow and limit the adjustment to a single spare.
pub(crate) fn reserve_tight(plan: &mut BusPlan, ports: &FluidPortRegistry, speed: f64) {
    if !super::height::can_change_columns(plan, ports)
        || !plan.overflow_items.is_empty()
        || plan.branches.iter().any(|b| {
            b.is_spoil_buffer
                || b.is_direct_drop
                || !b.catalyst_items.is_empty()
                || b.item_inputs
                    .iter()
                    .chain(&b.item_outputs)
                    .any(|(k, _)| ports.spoil_ticks(k).is_some())
        })
    {
        return;
    }
    let parts = &plan.branches;
    let mut supply = BTreeMap::<&str, (usize, f64)>::new();
    let mut demand = BTreeMap::<&str, (usize, f64, bool)>::new();
    for b in parts {
        if b.exact_machines <= 0. {
            return;
        }
        let scale = b.machine_count as f64 / b.exact_machines;
        for (k, r) in &b.item_outputs {
            let s = supply.entry(k.as_str()).or_default();
            s.0 += 1;
            s.1 += r * scale;
        }
        for (k, r) in &b.item_inputs {
            let d = demand.entry(k.as_str()).or_default();
            d.0 += 1;
            d.1 += r * scale;
            d.2 |= b.machine_count >= 3 && !b.machine_count.is_multiple_of(2) && scale < 1.1;
        }
    }
    let mut required = Vec::new();
    for (i, b) in parts.iter().enumerate() {
        let [(key, rate)] = b.item_outputs.as_slice() else {
            continue;
        };
        if b.beacon.is_some()
            || !b.fluid_outputs.is_empty()
            || b.machine_count < 2
            || b.exact_machines < 0.97 * b.machine_count as f64 - 1e-8
            || plan
                .target_outputs
                .iter()
                .chain(&plan.external_items)
                .any(|(k, _)| k == key)
            || rate * (b.machine_count + 1) as f64 / b.exact_machines
                > crate::belt_lanes::lane_capacity(speed) + 1e-7
        {
            continue;
        }
        let (n, installed) = supply[key.as_str()];
        let Some(&(consumers, requested, odd)) = demand.get(key.as_str()) else {
            continue;
        };
        if n != 1 || requested <= installed + 1e-7 {
            continue;
        }
        let unbalanced = odd && rate / b.exact_machines <= 0.2 && *rate <= 1.5 + 1e-8;
        let shared = consumers > 1;
        if !(shared || unbalanced) {
            continue;
        }
        let slack = b.item_inputs.iter().all(|(k, d)| {
            plan.external_items.iter().any(|(x, _)| x == k)
                || supply.get(k.as_str()).is_some_and(|s| s.1 > d * 1.04)
        });
        if slack {
            required.push(i);
        }
    }
    for i in required {
        plan.branches[i].machine_count += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opposing_single_tracks_count_only_a_shared_transfer() {
        let mut p = crate::tests::many_plan(1, 1);
        let mut source = p.branches[0].clone();
        source.item_outputs = vec![("part".into(), 10.)];
        let mut user = source.clone();
        user.item_inputs = vec![("part".into(), 4.)];
        user.item_outputs = vec![("out".into(), 1.)];
        let mut last = user.clone();
        last.item_inputs[0].1 = 6.;
        p.branches = vec![user, source, last];
        p.bus_opt.segment_flows = vec![crate::bus_opt::SegmentFlowSummary {
            resource: "part".into(),
            is_fluid: false,
            cut_net_flows: vec![0., -4., 6., 0.],
            peak_east_rate: 6.,
            peak_west_rate: 4.,
            band_capacity: 15.,
            east_boundaries: Vec::new(),
            east_lanes: 1,
            west_lanes: 1,
            active_cut_range: (0, 3),
        }];
        assert_eq!(band_pressure(&p), BandPressure::default());
        p.bus_opt.segment_flows[0].cut_net_flows = vec![0., -4., -1., 6., 0.];
        assert_eq!(
            band_pressure(&p),
            BandPressure {
                reverse_tracks: 1,
                split_transfers: 1
            }
        );
        p.bus_opt.segment_flows[0].cut_net_flows.insert(3, -1e-12);
        assert_eq!(band_pressure(&p), BandPressure::default());
        assert!(contested_fork(&[0., 4., 2., -3., 0.]));
        assert!(!contested_fork(&[0., 4., -3., 0.]));
    }
}
